//! LAN beacon: a second way to find devices, for networks where mDNS does
//! not get through (access points that drop multicast, PCs whose mDNS stack
//! is broken or blocked).
//!
//! A visible device answers "who is here?" on UDP port 47821 with the same
//! details its mDNS record carries ([`Presence`]). A browsing device
//! ([`Watcher`]) asks by broadcast on each local network every few seconds,
//! by unicast to the devices it already knows, and now and then by unicast
//! to every address of its /24, for networks that drop broadcast too.
//! Answers go back to the asker only.
//!
//! A query is padded to [`BEACON_QUERY_LEN`] bytes and an answer is never
//! longer, answers are rate limited, and only askers on local addresses
//! (private, link-local or shared) get one, so the beacon cannot be used to
//! flood someone else. Addresses come from where an answer came from, and a
//! send pins the fingerprint from the answer, so a forged answer can add a
//! wrong address to a device but cannot make a send reach another device.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use onedrop_proto::frame::{BEACON_QUERY_LEN, decode_beacon, encode_beacon};
use onedrop_proto::{ANNOUNCE_PORT, Announce, Beacon, DeviceId};
use tokio::sync::mpsc;

use crate::discovery::{Peer, PeerEvent};

/// How often a watcher asks again, by broadcast and of the devices it knows.
const ASK_EVERY: Duration = Duration::from_secs(5);
/// How long after starting a watcher sweeps its /24 a second time.
const SECOND_SWEEP: Duration = Duration::from_secs(10);
/// How often it sweeps after that.
const SWEEP_EVERY: Duration = Duration::from_secs(60);
/// A device that has not answered for this long is gone.
const GONE_AFTER: Duration = Duration::from_secs(16);
/// Most devices one watcher keeps track of.
const MAX_KNOWN: usize = 256;
/// Most addresses kept for one device.
const MAX_ADDRS: usize = 8;
/// Most local networks a watcher asks on.
const MAX_NETS: usize = 4;
/// Answers a device sends per second at most, and in one burst.
const ANSWERS_PER_SEC: f64 = 50.0;
const ANSWER_BURST: f64 = 100.0;
/// Askers a device remembers, to tell them when it leaves.
const MAX_ASKERS: usize = 64;
const ASKER_FOR: Duration = Duration::from_secs(30);
/// How long a socket read waits, so loops notice when to stop.
const TICK: Duration = Duration::from_millis(250);
/// How long the shared responder waits before it tries the port again.
const REBIND_EVERY: Duration = Duration::from_secs(5);

/// Whether `ip` is on a local network: the only askers that get an answer
/// and the only answers that are believed.
fn local(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private() || ip.is_link_local() || ip.is_loopback() || (a == 100 && b & 0xc0 == 64)
}

fn would_block(err: &std::io::Error) -> bool {
    matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

// ---- answering -------------------------------------------------------------

/// The answer this process gives, if any, and who asked lately.
#[derive(Default)]
struct Answering {
    /// Which [`Presence`] set the answer, so an older one that is dropped
    /// late does not clear a newer one's.
    token: u64,
    answer: Option<(DeviceId, Vec<u8>)>,
    askers: HashMap<SocketAddr, Instant>,
}

/// Answers queries on one socket, for as long as the process runs.
struct Responder {
    state: Mutex<Answering>,
    socket: Mutex<Option<Arc<UdpSocket>>>,
    tokens: AtomicU64,
}

impl Responder {
    fn state(&self) -> MutexGuard<'_, Answering> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn socket(&self) -> Option<Arc<UdpSocket>> {
        self.socket
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Starts answering on `addr` in a thread of its own. Binding is tried
    /// again every few seconds while another program holds the port.
    fn start(addr: SocketAddr) -> Result<Arc<Self>> {
        let me = Arc::new(Self {
            state: Mutex::new(Answering::default()),
            socket: Mutex::new(None),
            tokens: AtomicU64::new(0),
        });
        // Bound here at once when possible, so the first answer is not late.
        if let Ok(socket) = bind(addr) {
            *me.socket.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(socket));
        }
        let worker = Arc::clone(&me);
        std::thread::Builder::new()
            .name("onedrop-beacon".into())
            .spawn(move || worker.serve(addr))
            .context("starting the beacon")?;
        Ok(me)
    }

    fn serve(&self, addr: SocketAddr) {
        let mut budget = ANSWER_BURST;
        let mut last = Instant::now();
        let mut buf = [0u8; 2048];
        let mut warned = false;
        loop {
            let Some(socket) = self.socket() else {
                match bind(addr) {
                    Ok(socket) => {
                        *self.socket.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(Arc::new(socket));
                    }
                    Err(err) => {
                        if !warned {
                            tracing::info!("beacon port {addr} is busy ({err:#}); trying again");
                            warned = true;
                        }
                        std::thread::sleep(REBIND_EVERY);
                    }
                }
                continue;
            };
            let (len, from) = match socket.recv_from(&mut buf) {
                Ok(got) => got,
                Err(err) if would_block(&err) => continue,
                // Windows reports an earlier send's ICMP error here.
                Err(_) => continue,
            };
            let now = Instant::now();
            budget = (budget + now.duration_since(last).as_secs_f64() * ANSWERS_PER_SEC)
                .min(ANSWER_BURST);
            last = now;
            let SocketAddr::V4(from4) = from else {
                continue;
            };
            if len < BEACON_QUERY_LEN
                || from.port() == 0
                || !local(*from4.ip())
                || decode_beacon(&buf[..len]).ok() != Some(Beacon::Query)
                || budget < 1.0
            {
                continue;
            }
            let mut st = self.state();
            let Some((_, answer)) = st.answer.as_ref() else {
                continue;
            };
            if answer.len() > len {
                continue;
            }
            budget -= 1.0;
            let _ = socket.send_to(answer, from);
            st.askers
                .retain(|_, at| now.duration_since(*at) < ASKER_FOR);
            if st.askers.len() < MAX_ASKERS || st.askers.contains_key(&from) {
                st.askers.insert(from, now);
            }
        }
    }

    fn set(&self, token: u64, announce: &Announce) {
        let Ok(answer) = encode_beacon(&Beacon::Here(announce.clone())) else {
            return;
        };
        let mut st = self.state();
        st.token = token;
        st.answer = Some((announce.device.id, answer));
    }

    /// Stops answering for `token`, and tells recent askers this device left.
    fn withdraw(&self, token: u64) {
        let (id, askers) = {
            let mut st = self.state();
            if st.token != token {
                return;
            }
            let Some((id, _)) = st.answer.take() else {
                return;
            };
            (id, std::mem::take(&mut st.askers))
        };
        let (Some(socket), Ok(bye)) = (self.socket(), encode_beacon(&Beacon::Bye(id))) else {
            return;
        };
        let now = Instant::now();
        for (asker, at) in askers {
            if now.duration_since(at) < ASKER_FOR {
                let _ = socket.send_to(&bye, asker);
            }
        }
    }
}

fn bind(addr: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind(addr)?;
    socket.set_read_timeout(Some(TICK))?;
    Ok(socket)
}

/// The process's responder on [`ANNOUNCE_PORT`], started on first use.
fn responder() -> Result<Arc<Responder>> {
    static SHARED: OnceLock<Arc<Responder>> = OnceLock::new();
    if let Some(r) = SHARED.get() {
        return Ok(Arc::clone(r));
    }
    let started = Responder::start(SocketAddr::from(([0, 0, 0, 0], ANNOUNCE_PORT)))?;
    Ok(Arc::clone(SHARED.get_or_init(|| started)))
}

/// Keeps this device answering beacon queries until dropped.
pub struct Presence {
    responder: Arc<Responder>,
    token: u64,
}

/// Starts answering beacon queries with `announce`.
pub fn present(announce: &Announce) -> Result<Presence> {
    Presence::on(responder()?, announce)
}

impl Presence {
    fn on(responder: Arc<Responder>, announce: &Announce) -> Result<Self> {
        let token = responder.tokens.fetch_add(1, Ordering::Relaxed) + 1;
        responder.set(token, announce);
        Ok(Self { responder, token })
    }

    /// Answers with new details (a new name, port or flag) from now on.
    pub fn update(&self, announce: &Announce) {
        self.responder.set(self.token, announce);
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.responder.withdraw(self.token);
    }
}

// ---- asking ----------------------------------------------------------------

/// Where a watcher asks.
#[derive(Clone)]
struct Targets {
    port: u16,
    /// Broadcast on each local network and sweep its /24.
    networks: bool,
    /// Also ask these addresses (tests).
    fixed: Vec<SocketAddr>,
    /// Keep loopback addresses (tests).
    loopback: bool,
}

/// Asks for devices until dropped, reporting them as they come and go.
pub struct Watcher {
    rx: mpsc::Receiver<PeerEvent>,
}

/// Starts asking for devices, leaving out `me`.
pub fn watch(me: Option<DeviceId>) -> Result<Watcher> {
    watch_with(
        me,
        Targets {
            port: ANNOUNCE_PORT,
            networks: true,
            fixed: Vec::new(),
            loopback: false,
        },
    )
}

fn watch_with(me: Option<DeviceId>, targets: Targets) -> Result<Watcher> {
    let socket = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).context("beacon socket")?;
    socket.set_read_timeout(Some(TICK))?;
    // iPhones need Apple's multicast entitlement to broadcast; they still
    // ask by unicast.
    let broadcast = targets.networks && !cfg!(target_os = "ios");
    if broadcast {
        socket.set_broadcast(true)?;
    }
    let (tx, rx) = mpsc::channel(64);
    std::thread::Builder::new()
        .name("onedrop-beacon-watch".into())
        .spawn(move || ask_loop(&socket, me, &targets, broadcast, &tx))
        .context("starting the beacon watcher")?;
    Ok(Watcher { rx })
}

impl Watcher {
    /// The next change, or `None` once the watcher has stopped.
    pub async fn next(&mut self) -> Option<PeerEvent> {
        self.rx.recv().await
    }
}

struct Known {
    peer: Peer,
    seen: Instant,
    from: SocketAddr,
}

fn ask_loop(
    socket: &UdpSocket,
    me: Option<DeviceId>,
    targets: &Targets,
    broadcast: bool,
    tx: &mpsc::Sender<PeerEvent>,
) {
    let Ok(query) = encode_beacon(&Beacon::Query) else {
        return;
    };
    let started = Instant::now();
    let mut next_ask = started;
    let mut next_sweep = Some(started);
    let mut known: HashMap<DeviceId, Known> = HashMap::new();
    let mut buf = [0u8; 2048];
    loop {
        if tx.is_closed() {
            return;
        }
        let now = Instant::now();
        if now >= next_ask {
            let nets = if targets.networks {
                networks()
            } else {
                Vec::new()
            };
            if broadcast {
                for net in &nets {
                    let _ = socket.send_to(&query, (net.broadcast(), targets.port));
                }
            }
            for k in known.values() {
                let _ = socket.send_to(&query, k.from);
            }
            for addr in &targets.fixed {
                let _ = socket.send_to(&query, addr);
            }
            if targets.networks && next_sweep.is_some_and(|at| now >= at) {
                for net in &nets {
                    for ip in net.hosts() {
                        let _ = socket.send_to(&query, (ip, targets.port));
                    }
                }
                next_sweep = Some(if now.duration_since(started) < SECOND_SWEEP {
                    started + SECOND_SWEEP
                } else {
                    now + SWEEP_EVERY
                });
            }
            next_ask = now + ASK_EVERY;
        }

        let gone: Vec<DeviceId> = known
            .iter()
            .filter(|(_, k)| now.duration_since(k.seen) > GONE_AFTER)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            known.remove(&id);
            if tx.blocking_send(PeerEvent::Lost(id)).is_err() {
                return;
            }
        }

        let (len, from) = match socket.recv_from(&mut buf) {
            Ok(got) => got,
            Err(_) => continue,
        };
        let SocketAddr::V4(from4) = from else {
            continue;
        };
        if !local(*from4.ip()) {
            continue;
        }
        let event = match decode_beacon(&buf[..len]) {
            Ok(Beacon::Here(announce)) if Some(announce.device.id) != me => {
                let Some(peer) = peer_from(announce, from4, targets.loopback) else {
                    continue;
                };
                heard(&mut known, peer, from, Instant::now())
            }
            Ok(Beacon::Bye(id)) => known
                .get(&id)
                .is_some_and(|k| k.from.ip() == from.ip())
                .then(|| {
                    known.remove(&id);
                    PeerEvent::Lost(id)
                }),
            _ => None,
        };
        if let Some(event) = event
            && tx.blocking_send(event).is_err()
        {
            return;
        }
    }
}

/// Records an answer; returns what changed, if anything.
fn heard(
    known: &mut HashMap<DeviceId, Known>,
    mut peer: Peer,
    from: SocketAddr,
    now: Instant,
) -> Option<PeerEvent> {
    let id = peer.device.id;
    if !known.contains_key(&id) {
        if known.len() >= MAX_KNOWN {
            return None;
        }
        known.insert(
            id,
            Known {
                peer: peer.clone(),
                seen: now,
                from,
            },
        );
        return Some(PeerEvent::Found(peer));
    }
    let k = known.get_mut(&id)?;
    k.seen = now;
    k.from = from;
    // A device on two networks answers from both: keep every address.
    let mut addrs = k.peer.addrs.clone();
    for addr in &peer.addrs {
        if !addrs.contains(addr) && addrs.len() < MAX_ADDRS {
            addrs.push(*addr);
        }
    }
    peer.addrs = addrs;
    let same = k.peer.device == peer.device
        && k.peer.fingerprint == peer.fingerprint
        && k.peer.trusted_only == peer.trusted_only
        && k.peer.addrs == peer.addrs;
    if same {
        return None;
    }
    k.peer = peer.clone();
    Some(PeerEvent::Found(peer))
}

/// A peer from an answer that came from `from`.
fn peer_from(announce: Announce, from: SocketAddrV4, loopback: bool) -> Option<Peer> {
    let ip = *from.ip();
    let usable = !ip.is_link_local() && (!ip.is_loopback() || loopback);
    if !usable || announce.port == 0 || announce.device.id != announce.fingerprint.device_id() {
        return None;
    }
    let mut device = announce.device;
    device.sanitize();
    Some(Peer {
        device,
        fingerprint: announce.fingerprint,
        addrs: vec![SocketAddr::from((ip, announce.port))],
        trusted_only: announce.trusted_only,
    })
}

/// A local IPv4 network of this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Net {
    ip: Ipv4Addr,
    prefix: u8,
}

impl Net {
    fn mask(prefix: u8) -> u32 {
        u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0)
    }

    fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.ip) | !Self::mask(self.prefix))
    }

    /// The other addresses of this device's /24 (or of its smaller network).
    fn hosts(&self) -> impl Iterator<Item = Ipv4Addr> + use<> {
        let mask = Self::mask(self.prefix.max(24));
        let base = u32::from(self.ip) & mask;
        let me = self.ip;
        (base + 1..base | !mask)
            .map(Ipv4Addr::from)
            .filter(move |ip| *ip != me)
    }
}

/// This device's private IPv4 networks, at most [`MAX_NETS`]. Point-to-point
/// links (VPNs) and networks larger than a /16 are left out.
fn networks() -> Vec<Net> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut nets: Vec<Net> = Vec::new();
    for iface in ifaces {
        let if_addrs::IfAddr::V4(v4) = &iface.addr else {
            continue;
        };
        let net = Net {
            ip: v4.ip,
            prefix: v4.prefixlen,
        };
        if iface.is_p2p
            || !v4.ip.is_private()
            || !(16..=30).contains(&v4.prefixlen)
            || nets.contains(&net)
        {
            continue;
        }
        nets.push(net);
        if nets.len() == MAX_NETS {
            break;
        }
    }
    nets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;
    use onedrop_proto::{DeviceInfo, DeviceKind, Os};

    fn announce(name: &str) -> Announce {
        let identity = Identity::generate().unwrap();
        Announce {
            device: DeviceInfo {
                id: identity.device_id(),
                name: name.into(),
                kind: DeviceKind::Desktop,
                os: Os::Linux,
                app_version: "0.4.0".into(),
            },
            port: 47820,
            fingerprint: identity.fingerprint(),
            trusted_only: false,
        }
    }

    fn loopback_responder() -> (Arc<Responder>, SocketAddr) {
        let r = Responder::start(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let addr = r.socket().unwrap().local_addr().unwrap();
        (r, addr)
    }

    fn asker() -> UdpSocket {
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s
    }

    #[test]
    fn answers_only_full_size_queries() {
        let (r, addr) = loopback_responder();
        let me = announce("Blue Fox");
        let _presence = Presence::on(Arc::clone(&r), &me).unwrap();
        let s = asker();
        let mut buf = [0u8; 2048];

        // A short query gets nothing: no amplification.
        let query = encode_beacon(&Beacon::Query).unwrap();
        s.send_to(&query[..64], addr).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(400)))
            .unwrap();
        assert!(s.recv_from(&mut buf).is_err());

        s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        s.send_to(&query, addr).unwrap();
        let (n, _) = s.recv_from(&mut buf).unwrap();
        assert!(n <= query.len());
        assert_eq!(decode_beacon(&buf[..n]).unwrap(), Beacon::Here(me));
    }

    #[test]
    fn says_bye_to_recent_askers() {
        let (r, addr) = loopback_responder();
        let me = announce("Red Panda");
        let presence = Presence::on(Arc::clone(&r), &me).unwrap();
        let s = asker();
        let mut buf = [0u8; 2048];
        s.send_to(&encode_beacon(&Beacon::Query).unwrap(), addr)
            .unwrap();
        s.recv_from(&mut buf).unwrap();
        drop(presence);
        let (n, _) = s.recv_from(&mut buf).unwrap();
        assert_eq!(decode_beacon(&buf[..n]).unwrap(), Beacon::Bye(me.device.id));
        // Hidden now: queries go unanswered.
        s.set_read_timeout(Some(Duration::from_millis(400)))
            .unwrap();
        s.send_to(&encode_beacon(&Beacon::Query).unwrap(), addr)
            .unwrap();
        assert!(s.recv_from(&mut buf).is_err());
    }

    #[test]
    fn an_old_presence_does_not_clear_a_new_one() {
        let (r, addr) = loopback_responder();
        let old = Presence::on(Arc::clone(&r), &announce("Old")).unwrap();
        let new = announce("New");
        let _new = Presence::on(Arc::clone(&r), &new).unwrap();
        drop(old);
        let s = asker();
        let mut buf = [0u8; 2048];
        s.send_to(&encode_beacon(&Beacon::Query).unwrap(), addr)
            .unwrap();
        let (n, _) = s.recv_from(&mut buf).unwrap();
        assert_eq!(decode_beacon(&buf[..n]).unwrap(), Beacon::Here(new));
    }

    async fn next(w: &mut Watcher) -> PeerEvent {
        tokio::time::timeout(Duration::from_secs(8), w.next())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn watcher_finds_updates_and_loses_a_device() {
        let (r, addr) = loopback_responder();
        let mut me = announce("Quiet Owl");
        let presence = Presence::on(Arc::clone(&r), &me).unwrap();
        let mut w = watch_with(
            None,
            Targets {
                port: addr.port(),
                networks: false,
                fixed: vec![addr],
                loopback: true,
            },
        )
        .unwrap();
        let PeerEvent::Found(peer) = next(&mut w).await else {
            panic!("expected a device");
        };
        assert_eq!(peer.device.name, "Quiet Owl");
        assert_eq!(peer.addrs, vec![SocketAddr::from(([127, 0, 0, 1], 47820))]);

        me.device.name = "Loud Owl".into();
        presence.update(&me);
        let PeerEvent::Found(peer) = next(&mut w).await else {
            panic!("expected the new name");
        };
        assert_eq!(peer.device.name, "Loud Owl");

        drop(presence);
        let PeerEvent::Lost(id) = next(&mut w).await else {
            panic!("expected the device to leave");
        };
        assert_eq!(id, me.device.id);
    }

    /// Real network: run with
    /// `cargo test -p onedrop-core --lib -- --ignored beacon`.
    #[tokio::test]
    #[ignore = "uses the real network and port 47821"]
    async fn live_beacon_finds_this_device_on_the_lan() {
        let me = announce("Live Beacon");
        let _presence = present(&me).unwrap();
        let mut w = watch(None).unwrap();
        loop {
            if let PeerEvent::Found(peer) = next(&mut w).await
                && peer.device.id == me.device.id
            {
                assert!(peer.addrs.iter().all(|a| !a.ip().is_loopback()));
                println!("found at {:?}", peer.addrs);
                return;
            }
        }
    }

    #[test]
    fn answers_need_a_matching_fingerprint() {
        let mut a = announce("Forged");
        a.device.id = announce("Other").device.id;
        let from = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 9), 47821);
        assert!(peer_from(a, from, false).is_none());
        let ok = peer_from(announce("Fine"), from, false).unwrap();
        assert_eq!(ok.addrs, vec![SocketAddr::from(([192, 168, 1, 9], 47820))]);
        let lo = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 47821);
        assert!(peer_from(announce("Loop"), lo, false).is_none());
    }

    #[test]
    fn only_local_askers() {
        assert!(local(Ipv4Addr::new(192, 168, 0, 2)));
        assert!(local(Ipv4Addr::new(10, 1, 2, 3)));
        assert!(local(Ipv4Addr::new(172, 20, 0, 1)));
        assert!(local(Ipv4Addr::new(169, 254, 3, 3)));
        assert!(local(Ipv4Addr::new(100, 100, 1, 1)));
        assert!(!local(Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!local(Ipv4Addr::new(100, 128, 0, 1)));
    }

    #[test]
    fn sweeps_the_slash_24() {
        let net = Net {
            ip: Ipv4Addr::new(192, 168, 1, 20),
            prefix: 24,
        };
        let hosts: Vec<_> = net.hosts().collect();
        assert_eq!(hosts.len(), 253);
        assert_eq!(hosts[0], Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(*hosts.last().unwrap(), Ipv4Addr::new(192, 168, 1, 254));
        assert!(!hosts.contains(&net.ip));
        assert_eq!(net.broadcast(), Ipv4Addr::new(192, 168, 1, 255));

        // A /16 is swept only around this device; its broadcast is the /16's.
        let wide = Net {
            ip: Ipv4Addr::new(10, 0, 7, 9),
            prefix: 16,
        };
        assert_eq!(wide.hosts().count(), 253);
        assert_eq!(wide.broadcast(), Ipv4Addr::new(10, 0, 255, 255));

        // A /30 has two hosts, one of them this device.
        let small = Net {
            ip: Ipv4Addr::new(192, 168, 9, 5),
            prefix: 30,
        };
        assert_eq!(
            small.hosts().collect::<Vec<_>>(),
            vec![Ipv4Addr::new(192, 168, 9, 6)]
        );
    }
}
