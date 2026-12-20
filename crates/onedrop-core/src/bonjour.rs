//! Discovery through the system's own Bonjour daemon, using the DNS-SD API
//! in Apple's libSystem.
//!
//! iPhones block the raw multicast sockets that `mdns-sd` uses unless Apple
//! grants the app a multicast entitlement. Bonjour through the system daemon
//! needs only the Local Network permission and `NSBonjourServices` in
//! Info.plist, so the iPhone app uses this instead. It publishes and reads the
//! same `_onedrop._udp` records, so both kinds of device see each other.
//!
//! Every DNS-SD reference lives on one thread, which waits on their sockets
//! and runs their callbacks; nothing here is shared between threads except a
//! stop flag and a channel.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use onedrop_proto::{DeviceId, MDNS_SERVICE};
use tokio::sync::mpsc;

use crate::discovery::{Peer, PeerEvent};

type ServiceRef = *mut c_void;
type Flags = u32;
type ErrorCode = i32;

const FLAG_MORE_COMING: Flags = 0x1;
const FLAG_ADD: Flags = 0x2;
const PROTOCOL_IPV4: u32 = 0x1;
const NO_ERROR: ErrorCode = 0;

type RegisterReply = unsafe extern "C" fn(
    ServiceRef,
    Flags,
    ErrorCode,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);
type BrowseReply = unsafe extern "C" fn(
    ServiceRef,
    Flags,
    u32,
    ErrorCode,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);
type ResolveReply = unsafe extern "C" fn(
    ServiceRef,
    Flags,
    u32,
    ErrorCode,
    *const c_char,
    *const c_char,
    u16,
    u16,
    *const u8,
    *mut c_void,
);
type AddrReply = unsafe extern "C" fn(
    ServiceRef,
    Flags,
    u32,
    ErrorCode,
    *const c_char,
    *const libc::sockaddr,
    u32,
    *mut c_void,
);

unsafe extern "C" {
    fn DNSServiceRegister(
        sd: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port_be: u16,
        txt_len: u16,
        txt: *const c_void,
        reply: Option<RegisterReply>,
        context: *mut c_void,
    ) -> ErrorCode;
    fn DNSServiceBrowse(
        sd: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        regtype: *const c_char,
        domain: *const c_char,
        reply: BrowseReply,
        context: *mut c_void,
    ) -> ErrorCode;
    fn DNSServiceResolve(
        sd: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        reply: ResolveReply,
        context: *mut c_void,
    ) -> ErrorCode;
    fn DNSServiceGetAddrInfo(
        sd: *mut ServiceRef,
        flags: Flags,
        interface: u32,
        protocol: u32,
        host: *const c_char,
        reply: AddrReply,
        context: *mut c_void,
    ) -> ErrorCode;
    fn DNSServiceRefSockFD(sd: ServiceRef) -> c_int;
    fn DNSServiceProcessResult(sd: ServiceRef) -> ErrorCode;
    fn DNSServiceRefDeallocate(sd: ServiceRef);
}

/// `_onedrop._udp`, as DNS-SD wants it (no domain).
fn regtype() -> CString {
    let t = MDNS_SERVICE
        .trim_end_matches('.')
        .trim_end_matches(".local");
    CString::new(t).expect("no NUL in the service type")
}

/// A TXT record: each `key=value` behind its length byte.
pub(crate) fn txt_record(props: &[(&str, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in props {
        let mut entry = format!("{k}={v}").into_bytes();
        entry.truncate(255);
        out.push(entry.len() as u8);
        out.extend_from_slice(&entry);
    }
    out
}

pub(crate) fn parse_txt(bytes: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = bytes;
    while let Some((&len, tail)) = rest.split_first() {
        let len = usize::from(len).min(tail.len());
        let (entry, next) = tail.split_at(len);
        rest = next;
        let text = String::from_utf8_lossy(entry);
        if let Some((k, v)) = text.split_once('=') {
            out.entry(k.to_ascii_lowercase())
                .or_insert_with(|| v.to_owned());
        }
    }
    out
}

/// Waits until one of `refs` has something to read, for at most `wait`.
/// Returns the indexes that do.
fn ready(refs: &[ServiceRef], wait: Duration) -> Vec<usize> {
    let mut fds: Vec<libc::pollfd> = refs
        .iter()
        .map(|sd| libc::pollfd {
            // SAFETY: every ref here is live; this only reads its socket.
            fd: unsafe { DNSServiceRefSockFD(*sd) },
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let ms = wait.as_millis().min(i32::MAX as u128) as c_int;
    // SAFETY: `fds` is a valid array of `fds.len()` entries.
    let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    if n <= 0 {
        return Vec::new();
    }
    fds.iter()
        .enumerate()
        .filter(|(_, p)| p.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0)
        .map(|(i, _)| i)
        .collect()
}

// ---- advertising -----------------------------------------------------------

/// Keeps this device registered with Bonjour until dropped.
pub struct Advertiser {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

unsafe extern "C" fn on_registered(
    _sd: ServiceRef,
    _flags: Flags,
    error: ErrorCode,
    name: *const c_char,
    _regtype: *const c_char,
    _domain: *const c_char,
    _ctx: *mut c_void,
) {
    if error != NO_ERROR {
        tracing::warn!("Bonjour registration failed: {error}");
    } else if !name.is_null() {
        // SAFETY: DNS-SD passes a NUL-terminated name.
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        tracing::debug!("Bonjour: registered as {name}");
    }
}

/// Registers `instance` at `port` with the given TXT record. The system adds
/// this device's own host name and addresses.
pub fn advertise(instance: &str, port: u16, txt: Vec<u8>) -> Result<Advertiser> {
    let name = CString::new(instance.replace('\0', ""))?;
    let stop = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("onedrop-bonjour-ad".into())
        .spawn(move || {
            let mut sd: ServiceRef = std::ptr::null_mut();
            let kind = regtype();
            // SAFETY: all pointers are valid C strings or buffers that live
            // through the call; DNS-SD copies them.
            let err = unsafe {
                DNSServiceRegister(
                    &mut sd,
                    0,
                    0,
                    name.as_ptr(),
                    kind.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    port.to_be(),
                    txt.len() as u16,
                    txt.as_ptr().cast(),
                    Some(on_registered),
                    std::ptr::null_mut(),
                )
            };
            if err != NO_ERROR {
                let _ = started_tx.send(Err(anyhow!("Bonjour could not register (error {err})")));
                return;
            }
            let _ = started_tx.send(Ok(()));
            while !flag.load(Ordering::Relaxed) {
                if !ready(&[sd], Duration::from_millis(300)).is_empty() {
                    // SAFETY: `sd` is live until deallocated below.
                    unsafe { DNSServiceProcessResult(sd) };
                }
            }
            // SAFETY: last use; this also withdraws the record.
            unsafe { DNSServiceRefDeallocate(sd) };
        })?;
    started_rx
        .recv()
        .map_err(|_| anyhow!("Bonjour thread stopped"))??;
    Ok(Advertiser {
        stop,
        thread: Some(thread),
    })
}

// ---- browsing --------------------------------------------------------------

/// Reports peers as they come and go until dropped.
pub struct Watcher {
    rx: mpsc::UnboundedReceiver<PeerEvent>,
    stop: Arc<AtomicBool>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Watcher {
    pub async fn next(&mut self) -> Option<PeerEvent> {
        self.rx.recv().await
    }
}

/// How long a device may take to answer before it is given up on.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
/// After the first address, how long to wait for more.
const MORE_ADDRS: Duration = Duration::from_millis(300);

/// A device seen by the browse, being resolved to its record and addresses.
struct Pending {
    instance: String,
    started: Instant,
    sd: ServiceRef,
    step: Step,
    props: HashMap<String, String>,
    host: CString,
    port: u16,
    addrs: Vec<Ipv4Addr>,
    first_addr: Option<Instant>,
    addrs_done: bool,
}

#[derive(PartialEq)]
enum Step {
    Resolving,
    Resolved,
    Addresses,
}

struct Browse {
    /// Instances seen by the browse that are not resolved yet.
    seen: Vec<(String, Flags)>,
}

unsafe extern "C" fn on_browse(
    _sd: ServiceRef,
    flags: Flags,
    _interface: u32,
    error: ErrorCode,
    name: *const c_char,
    _regtype: *const c_char,
    _domain: *const c_char,
    ctx: *mut c_void,
) {
    if error != NO_ERROR || name.is_null() {
        return;
    }
    // SAFETY: `ctx` is the `Browse` owned by the watcher thread, which is
    // the only thread running callbacks; DNS-SD passes a C string.
    let browse = unsafe { &mut *ctx.cast::<Browse>() };
    let name = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    browse.seen.push((name, flags));
}

unsafe extern "C" fn on_resolve(
    _sd: ServiceRef,
    _flags: Flags,
    _interface: u32,
    error: ErrorCode,
    _fullname: *const c_char,
    host: *const c_char,
    port_be: u16,
    txt_len: u16,
    txt: *const u8,
    ctx: *mut c_void,
) {
    // SAFETY: `ctx` is a boxed `Pending` owned by the watcher thread.
    let p = unsafe { &mut *ctx.cast::<Pending>() };
    if error != NO_ERROR || host.is_null() || p.step != Step::Resolving {
        return;
    }
    p.host = unsafe { CStr::from_ptr(host) }.to_owned();
    p.port = u16::from_be(port_be);
    let bytes = if txt.is_null() {
        &[][..]
    } else {
        // SAFETY: DNS-SD passes `txt_len` readable bytes.
        unsafe { std::slice::from_raw_parts(txt, usize::from(txt_len)) }
    };
    p.props = parse_txt(bytes);
    p.step = Step::Resolved;
}

unsafe extern "C" fn on_address(
    _sd: ServiceRef,
    flags: Flags,
    _interface: u32,
    error: ErrorCode,
    _host: *const c_char,
    addr: *const libc::sockaddr,
    _ttl: u32,
    ctx: *mut c_void,
) {
    // SAFETY: `ctx` is a boxed `Pending` owned by the watcher thread.
    let p = unsafe { &mut *ctx.cast::<Pending>() };
    if error == NO_ERROR && flags & FLAG_ADD != 0 && !addr.is_null() {
        // SAFETY: a non-null address from DNS-SD; its family says its type.
        if unsafe { (*addr).sa_family } as c_int == libc::AF_INET {
            let sin = unsafe { &*addr.cast::<libc::sockaddr_in>() };
            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            if !p.addrs.contains(&ip) {
                p.addrs.push(ip);
            }
            p.first_addr.get_or_insert_with(Instant::now);
        }
    }
    if flags & FLAG_MORE_COMING == 0 && !p.addrs.is_empty() {
        p.addrs_done = true;
    }
}

/// Starts browsing for `_onedrop._udp`, leaving out `me`.
pub fn watch(me: Option<DeviceId>) -> Result<Watcher> {
    let (tx, rx) = mpsc::unbounded_channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let flag = stop.clone();
    std::thread::Builder::new()
        .name("onedrop-bonjour".into())
        .spawn(move || {
            let mut browse = Box::new(Browse { seen: Vec::new() });
            let kind = regtype();
            let mut sd: ServiceRef = std::ptr::null_mut();
            // SAFETY: valid strings; the context box outlives the reference
            // (it is deallocated before the box is dropped, below).
            let err = unsafe {
                DNSServiceBrowse(
                    &mut sd,
                    0,
                    0,
                    kind.as_ptr(),
                    std::ptr::null(),
                    on_browse,
                    (&mut *browse as *mut Browse).cast(),
                )
            };
            if err != NO_ERROR {
                let _ = started_tx.send(Err(anyhow!("Bonjour could not browse (error {err})")));
                return;
            }
            let _ = started_tx.send(Ok(()));
            run_watch(sd, &mut browse, &kind, me, &tx, &flag);
            // SAFETY: last use of the browse reference.
            unsafe { DNSServiceRefDeallocate(sd) };
        })?;
    started_rx
        .recv()
        .map_err(|_| anyhow!("Bonjour thread stopped"))??;
    Ok(Watcher { rx, stop })
}

fn run_watch(
    browse_sd: ServiceRef,
    browse: &mut Browse,
    kind: &CStr,
    me: Option<DeviceId>,
    tx: &mpsc::UnboundedSender<PeerEvent>,
    stop: &AtomicBool,
) {
    let mut pending: Vec<Box<Pending>> = Vec::new();
    // Instance name → device, for the devices reported as found.
    let mut instances: HashMap<String, DeviceId> = HashMap::new();
    let end = |p: &mut Pending| {
        if !p.sd.is_null() {
            // SAFETY: a live reference owned by this thread.
            unsafe { DNSServiceRefDeallocate(p.sd) };
            p.sd = std::ptr::null_mut();
        }
    };

    while !stop.load(Ordering::Relaxed) && !tx.is_closed() {
        let mut refs = vec![browse_sd];
        refs.extend(pending.iter().filter(|p| !p.sd.is_null()).map(|p| p.sd));
        let wait = if pending.iter().any(|p| p.first_addr.is_some()) {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(300)
        };
        for i in ready(&refs, wait) {
            // SAFETY: each is live; callbacks run here, on this thread.
            unsafe { DNSServiceProcessResult(refs[i]) };
        }

        // New and gone instances from the browse.
        for (name, flags) in browse.seen.drain(..) {
            if flags & FLAG_ADD != 0 {
                if instances.contains_key(&name) || pending.iter().any(|p| p.instance == name) {
                    continue;
                }
                let Ok(cname) = CString::new(name.clone()) else {
                    continue;
                };
                let mut p = Box::new(Pending {
                    instance: name,
                    started: Instant::now(),
                    sd: std::ptr::null_mut(),
                    step: Step::Resolving,
                    props: HashMap::new(),
                    host: CString::default(),
                    port: 0,
                    addrs: Vec::new(),
                    first_addr: None,
                    addrs_done: false,
                });
                let ctx: *mut Pending = &mut *p;
                let local = CString::new("local.").expect("no NUL");
                // SAFETY: valid strings; `p` is boxed, so `ctx` stays valid
                // until the reference is deallocated.
                let err = unsafe {
                    DNSServiceResolve(
                        &mut p.sd,
                        0,
                        // Any interface: a service of this very device is
                        // also reported on the local-only one, which
                        // resolves to 127.0.0.1.
                        0,
                        cname.as_ptr(),
                        kind.as_ptr(),
                        local.as_ptr(),
                        on_resolve,
                        ctx.cast(),
                    )
                };
                if err == NO_ERROR {
                    pending.push(p);
                }
            } else {
                pending.retain_mut(|p| {
                    if p.instance == name {
                        end(p);
                        false
                    } else {
                        true
                    }
                });
                if let Some(id) = instances.remove(&name)
                    && !instances.values().any(|other| *other == id)
                {
                    let _ = tx.send(PeerEvent::Lost(id));
                }
            }
        }

        // Resolved records go on to their addresses; finished ones are reported.
        let now = Instant::now();
        pending.retain_mut(|p| {
            if p.step == Step::Resolved {
                end(p);
                p.step = Step::Addresses;
                let ctx: *mut Pending = &mut **p;
                // SAFETY: as above.
                let err = unsafe {
                    DNSServiceGetAddrInfo(
                        &mut p.sd,
                        0,
                        0,
                        PROTOCOL_IPV4,
                        p.host.as_ptr(),
                        on_address,
                        ctx.cast(),
                    )
                };
                if err != NO_ERROR {
                    return false;
                }
            }
            let settled = p.addrs_done
                || p.first_addr
                    .is_some_and(|t| now.duration_since(t) >= MORE_ADDRS);
            if p.step == Step::Addresses && settled {
                end(p);
                let props = std::mem::take(&mut p.props);
                if let Some(peer) = crate::discovery::peer_from(
                    |k| props.get(k).map(String::as_str),
                    p.port,
                    &p.addrs,
                ) && Some(peer.device.id) != me
                {
                    instances.insert(p.instance.clone(), peer.device.id);
                    let _ = tx.send(PeerEvent::Found(peer));
                }
                return false;
            }
            if now.duration_since(p.started) > RESOLVE_TIMEOUT {
                end(p);
                return false;
            }
            true
        });
    }
    for p in &mut pending {
        end(p);
    }
}

/// Peers found within `duration`, leaving out `me`.
pub async fn browse(duration: Duration, me: Option<DeviceId>) -> Result<Vec<Peer>> {
    let mut watcher = watch(me)?;
    let mut found: HashMap<DeviceId, Peer> = HashMap::new();
    let deadline = tokio::time::Instant::now() + duration;
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, watcher.next()).await {
        match event {
            PeerEvent::Found(peer) => {
                found.insert(peer.device.id, peer);
            }
            PeerEvent::Lost(id) => {
                found.remove(&id);
            }
        }
    }
    Ok(found.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_round_trip() {
        let txt = txt_record(&[
            ("v", "2".into()),
            ("n", "Ali’s Mac=1".into()),
            ("id", "ab".into()),
        ]);
        let props = parse_txt(&txt);
        assert_eq!(props["v"], "2");
        assert_eq!(props["n"], "Ali’s Mac=1");
        assert_eq!(props["id"], "ab");
        // A length byte past the end does not read out of bounds.
        assert!(parse_txt(&[200, b'a', b'=']).contains_key("a"));
        assert!(parse_txt(&[]).is_empty());
    }
}

/// Talks to the real Bonjour daemon and mDNS on this machine's network, so
/// it is not part of the normal run: `cargo test -p onedrop-core -- --ignored bonjour`.
#[cfg(test)]
mod live {
    use super::*;
    use crate::identity::Identity;
    use onedrop_proto::DeviceKind;

    /// Waits until `id` is among the peers `seen` so far (kept across calls).
    async fn find(
        mut next: impl AsyncFnMut() -> Option<PeerEvent>,
        seen: &mut HashMap<DeviceId, Peer>,
        id: DeviceId,
    ) -> Option<Peer> {
        let wait = tokio::time::sleep(Duration::from_secs(15));
        tokio::pin!(wait);
        while !seen.contains_key(&id) {
            tokio::select! {
                _ = &mut wait => return None,
                ev = next() => if let PeerEvent::Found(p) = ev? {
                    seen.insert(p.device.id, p);
                },
            }
        }
        seen.get(&id).cloned()
    }

    #[tokio::test]
    #[ignore = "uses the local network"]
    async fn bonjour_and_mdns_see_each_other() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let da = crate::local_device_info(&a, Some("Bonjour Test A"), DeviceKind::Cli);
        let db = crate::local_device_info(&b, Some("mDNS Test B"), DeviceKind::Cli);

        // A advertises through the system daemon, B through mdns-sd.
        let txt = txt_record(&crate::discovery::test_props(&da, &a.fingerprint()));
        let _ad_a = advertise("Bonjour Test A 1", 40001, txt).unwrap();
        let _ad_b =
            crate::discovery::advertise_mdns_for_test(&db, &b.fingerprint(), 40002).unwrap();

        let mut bonjour = watch(None).unwrap();
        let mut mdns = crate::discovery::watch_mdns_for_test().unwrap();

        let (mut via_bonjour, mut via_mdns) = (HashMap::new(), HashMap::new());
        let seen = find(async || bonjour.next().await, &mut via_bonjour, db.id)
            .await
            .expect("Bonjour finds the mdns-sd device");
        assert_eq!(seen.device.name, "mDNS Test B");
        assert!(seen.addrs.iter().all(|a| a.port() == 40002));
        let seen = find(async || mdns.next().await, &mut via_mdns, da.id)
            .await
            .expect("mdns-sd finds the Bonjour device");
        assert_eq!(seen.device.name, "Bonjour Test A");
        assert!(seen.addrs.iter().all(|a| a.port() == 40001));
        let seen = find(async || bonjour.next().await, &mut via_bonjour, da.id)
            .await
            .expect("Bonjour finds itself");
        assert_eq!(seen.fingerprint, a.fingerprint());
    }
}
