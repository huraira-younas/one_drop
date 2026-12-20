//! Discovery: advertise this device and find peers on the LAN.
//!
//! mDNS / DNS-SD first: service type `_onedrop._udp.local.`; the TXT record
//! carries the protocol version, device id, name, kind, OS and certificate
//! fingerprint, so a peer found here can be connected to with its
//! fingerprint pinned. The LAN beacon ([`crate::beacon`]) runs beside it
//! with the same details, for networks where mDNS does not get through.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use onedrop_proto::{
    Announce, DeviceId, DeviceInfo, DeviceKind, Fingerprint, MDNS_SERVICE, Os, PROTOCOL_VERSION,
};

use crate::beacon;
use tokio::time::Instant;

/// A peer found on the network.
#[derive(Debug, Clone)]
pub struct Peer {
    pub device: DeviceInfo,
    pub fingerprint: Fingerprint,
    pub addrs: Vec<SocketAddr>,
    /// The peer asks to be shown only to devices that trust it. This is a
    /// courtesy flag in a public record, not access control: the peer also
    /// declines offers from devices it does not trust.
    pub trusted_only: bool,
}

/// A change seen by [`Watcher`].
#[derive(Debug, Clone)]
pub enum PeerEvent {
    /// A peer appeared or its record changed (name, addresses, flags).
    Found(Peer),
    /// A peer stopped advertising, or its record expired.
    Lost(DeviceId),
}

/// Whether to use the system's Bonjour daemon instead of `mdns-sd`: always
/// on iPhones (raw multicast needs an entitlement there), and on a Mac when
/// `ONEDROP_BONJOUR` is set, to try it.
#[cfg(target_vendor = "apple")]
fn system_bonjour() -> bool {
    cfg!(target_os = "ios")
        || (cfg!(target_vendor = "apple") && std::env::var_os("ONEDROP_BONJOUR").is_some())
}

/// Keeps this device advertised until dropped.
pub struct Advertiser {
    /// mDNS or Bonjour; `None` if it could not start (the beacon still
    /// announces the device).
    inner: Option<AdInner>,
    /// Answers LAN beacon queries; `None` if the beacon could not start.
    presence: Option<beacon::Presence>,
}

enum AdInner {
    Mdns {
        daemon: ServiceDaemon,
        fullname: String,
    },
    /// `None` only for a moment while it registers again.
    #[cfg(target_vendor = "apple")]
    Bonjour(Option<crate::bonjour::Advertiser>),
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        match &self.inner {
            Some(AdInner::Mdns { daemon, fullname }) => {
                let _ = daemon.unregister(fullname);
                let _ = daemon.shutdown();
            }
            // Withdraws itself when dropped.
            #[cfg(target_vendor = "apple")]
            Some(AdInner::Bonjour(_)) => {}
            None => {}
        }
    }
}

/// Starts advertising `device` on all interfaces at `port`.
pub fn advertise(device: &DeviceInfo, fingerprint: &Fingerprint, port: u16) -> Result<Advertiser> {
    advertise_with(device, fingerprint, port, false)
}

/// Like [`advertise`]; `trusted_only` asks browsers that do not trust this
/// device to leave it out of their lists. Fails only if neither mDNS nor
/// the LAN beacon could start: either one is enough to be found.
pub fn advertise_with(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
    trusted_only: bool,
) -> Result<Advertiser> {
    let inner = start_ad(device, fingerprint, port, trusted_only);
    let presence = beacon::present(&announce(device, fingerprint, port, trusted_only));
    let (inner, presence) = match (inner, presence) {
        (Err(err), Err(_)) => return Err(err),
        (inner, presence) => (
            inner
                .inspect_err(|err| tracing::warn!("mDNS not started: {err:#}"))
                .ok(),
            presence
                .inspect_err(|err| tracing::warn!("LAN beacon not started: {err:#}"))
                .ok(),
        ),
    };
    Ok(Advertiser { inner, presence })
}

fn announce(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
    trusted_only: bool,
) -> Announce {
    Announce {
        device: device.clone(),
        port,
        fingerprint: *fingerprint,
        trusted_only,
    }
}

fn start_ad(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
    trusted_only: bool,
) -> Result<AdInner> {
    #[cfg(target_vendor = "apple")]
    if system_bonjour() {
        let txt = crate::bonjour::txt_record(&props(device, fingerprint, trusted_only));
        let ad = crate::bonjour::advertise(&instance_name(device), port, txt)?;
        return Ok(AdInner::Bonjour(Some(ad)));
    }
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
    let info = service_info(device, fingerprint, port, trusted_only)?;
    let fullname = info.get_fullname().to_owned();
    daemon.register(info).context("registering mDNS service")?;
    Ok(AdInner::Mdns { daemon, fullname })
}

impl Advertiser {
    /// Re-announces with new details (a new name, port or flag) on the same
    /// mDNS daemon, so browsers see an update rather than the device leaving
    /// and coming back.
    pub fn update(
        &mut self,
        device: &DeviceInfo,
        fingerprint: &Fingerprint,
        port: u16,
        trusted_only: bool,
    ) -> Result<()> {
        if let Some(presence) = &self.presence {
            presence.update(&announce(device, fingerprint, port, trusted_only));
        }
        match &mut self.inner {
            // mDNS could not start before; try again with the new details.
            None => {
                self.inner = start_ad(device, fingerprint, port, trusted_only)
                    .inspect_err(|err| tracing::debug!("mDNS still not started: {err:#}"))
                    .ok();
            }
            Some(AdInner::Mdns {
                daemon,
                fullname: old,
            }) => {
                let info = service_info(device, fingerprint, port, trusted_only)?;
                let fullname = info.get_fullname().to_owned();
                if fullname != *old {
                    let _ = daemon.unregister(old);
                }
                daemon.register(info).context("registering mDNS service")?;
                *old = fullname;
            }
            #[cfg(target_vendor = "apple")]
            Some(AdInner::Bonjour(ad)) => {
                // Withdrawn first, so the new record does not clash with the
                // old one's name. Browsers see it leave and come back.
                drop(ad.take());
                self.inner = Some(start_ad(device, fingerprint, port, trusted_only)?);
            }
        }
        Ok(())
    }
}

fn instance_name(device: &DeviceInfo) -> String {
    format!("{} {}", device.name, &device.id.to_hex()[..6])
}

fn props(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    trusted_only: bool,
) -> Vec<(&'static str, String)> {
    vec![
        ("v", PROTOCOL_VERSION.to_string()),
        ("id", device.id.to_hex()),
        ("n", device.name.clone()),
        ("t", kind_str(device.kind).to_owned()),
        ("os", os_str(device.os).to_owned()),
        ("fp", fingerprint.to_hex()),
        (
            "vis",
            if trusted_only { "trusted" } else { "all" }.to_owned(),
        ),
    ]
}

fn service_info(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
    trusted_only: bool,
) -> Result<ServiceInfo> {
    let instance = instance_name(device);
    let host = format!("onedrop-{}.local.", &device.id.to_hex()[..12]);
    let props: HashMap<String, String> = props(device, fingerprint, trusted_only)
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    Ok(ServiceInfo::new(MDNS_SERVICE, &instance, &host, "", port, props)?.enable_addr_auto())
}

/// Listens for `duration` and returns the peers found, excluding `me`, by
/// mDNS and the LAN beacon together.
pub async fn browse(duration: Duration, me: Option<DeviceId>) -> Result<Vec<Peer>> {
    let (found, beaconed) = tokio::join!(browse_mdns(duration, me), browse_beacon(duration, me));
    let mut peers: HashMap<DeviceId, Peer> = HashMap::new();
    let found = match (found, beaconed.is_empty()) {
        (Ok(found), _) => found,
        // mDNS failed, but the beacon still found devices.
        (Err(err), false) => {
            tracing::warn!("mDNS browsing failed: {err:#}");
            Vec::new()
        }
        (Err(err), true) => return Err(err),
    };
    for peer in found.into_iter().chain(beaconed) {
        add_peer(&mut peers, peer);
    }
    let mut peers: Vec<Peer> = peers.into_values().collect();
    peers.sort_by(|a, b| a.device.name.cmp(&b.device.name));
    Ok(peers)
}

fn add_peer(peers: &mut HashMap<DeviceId, Peer>, peer: Peer) {
    peers
        .entry(peer.device.id)
        .and_modify(|known| {
            for addr in &peer.addrs {
                if !known.addrs.contains(addr) && known.addrs.len() < MAX_ADDRS {
                    known.addrs.push(*addr);
                }
            }
        })
        .or_insert(peer);
}

async fn browse_beacon(duration: Duration, me: Option<DeviceId>) -> Vec<Peer> {
    let mut peers: HashMap<DeviceId, Peer> = HashMap::new();
    let Ok(mut watcher) = beacon::watch(me) else {
        return Vec::new();
    };
    let deadline = Instant::now() + duration;
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, watcher.next()).await {
        match event {
            PeerEvent::Found(peer) => add_peer(&mut peers, peer),
            PeerEvent::Lost(id) => {
                peers.remove(&id);
            }
        }
    }
    peers.into_values().collect()
}

async fn browse_mdns(duration: Duration, me: Option<DeviceId>) -> Result<Vec<Peer>> {
    #[cfg(target_vendor = "apple")]
    if system_bonjour() {
        return crate::bonjour::browse(duration, me).await;
    }
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
    let events = daemon.browse(MDNS_SERVICE)?;
    let deadline = Instant::now() + duration;
    let mut peers: HashMap<DeviceId, Peer> = HashMap::new();
    while let Ok(Ok(event)) = tokio::time::timeout_at(deadline, events.recv_async()).await {
        if let ServiceEvent::ServiceResolved(service) = event
            && let Some(peer) = parse(&service)
            && Some(peer.device.id) != me
        {
            add_peer(&mut peers, peer);
        }
    }
    let _ = daemon.shutdown();
    Ok(peers.into_values().collect())
}

/// Browses until dropped, reporting peers as they come and go.
pub struct Watcher {
    /// mDNS or Bonjour; `None` if it could not start or stopped.
    inner: Option<WatchInner>,
    /// The LAN beacon beside mDNS; `None` if it could not start or stopped.
    beacon: Option<beacon::Watcher>,
    /// Which sources see each device ([`FROM_MDNS`], [`FROM_BEACON`]). A
    /// device is lost only when no source sees it.
    seen: HashMap<DeviceId, u8>,
    /// When to ask after devices that only mDNS sees.
    next_check: Instant,
}

const FROM_MDNS: u8 = 1;
const FROM_BEACON: u8 = 2;
/// How often devices seen only through mDNS are asked after.
const MDNS_CHECK_EVERY: Duration = Duration::from_secs(15);
/// Most devices whose sources are tracked.
const MAX_SEEN: usize = 1024;

enum WatchInner {
    Mdns(MdnsWatcher),
    #[cfg(target_vendor = "apple")]
    Bonjour(crate::bonjour::Watcher),
}

struct MdnsWatcher {
    daemon: ServiceDaemon,
    events: mdns_sd::Receiver<ServiceEvent>,
    me: Option<DeviceId>,
    /// mDNS instance name to device; one device can briefly have two
    /// instances while it renames itself.
    instances: HashMap<String, DeviceId>,
}

impl Drop for MdnsWatcher {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(MDNS_SERVICE);
        let _ = self.daemon.shutdown();
    }
}

/// Starts browsing for peers, leaving out `me`.
pub fn watch(me: Option<DeviceId>) -> Result<Watcher> {
    let (inner, beacon) = match (watch_mdns(me), beacon::watch(me)) {
        (Err(err), Err(_)) => return Err(err),
        (inner, beacon) => (
            inner
                .inspect_err(|err| tracing::warn!("mDNS browsing not started: {err:#}"))
                .ok(),
            beacon
                .inspect_err(|err| tracing::warn!("LAN beacon not started: {err:#}"))
                .ok(),
        ),
    };
    Ok(Watcher {
        inner,
        beacon,
        seen: HashMap::new(),
        next_check: Instant::now() + MDNS_CHECK_EVERY,
    })
}

fn watch_mdns(me: Option<DeviceId>) -> Result<WatchInner> {
    #[cfg(target_vendor = "apple")]
    if system_bonjour() {
        return Ok(WatchInner::Bonjour(crate::bonjour::watch(me)?));
    }
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
    let events = daemon.browse(MDNS_SERVICE)?;
    Ok(WatchInner::Mdns(MdnsWatcher {
        daemon,
        events,
        me,
        instances: HashMap::new(),
    }))
}

impl WatchInner {
    /// Asks the network whether `id` is still there. mDNS forgets it if it
    /// does not answer (and says so as a `Lost`), instead of waiting for its
    /// records to run out. The system's Bonjour does this by itself.
    fn verify(&self, id: DeviceId) {
        match self {
            WatchInner::Mdns(w) => w.verify(id),
            #[cfg(target_vendor = "apple")]
            WatchInner::Bonjour(_) => {}
        }
    }

    /// Cancel-safe: an event is taken only when it is returned.
    async fn next(&mut self) -> Option<PeerEvent> {
        match self {
            WatchInner::Mdns(w) => w.next().await,
            #[cfg(target_vendor = "apple")]
            WatchInner::Bonjour(w) => w.next().await,
        }
    }
}

impl Watcher {
    /// The next change, or `None` once mDNS browsing stopped (or the
    /// beacon, if mDNS could not start).
    pub async fn next(&mut self) -> Option<PeerEvent> {
        loop {
            let (event, from) = match (&mut self.inner, &mut self.beacon) {
                (Some(inner), Some(beacon)) => tokio::select! {
                    // mDNS stopping ends the watcher, so it is started again.
                    event = inner.next() => (event?, FROM_MDNS),
                    event = beacon.next() => match event {
                        Some(event) => (event, FROM_BEACON),
                        None => {
                            self.beacon = None;
                            continue;
                        }
                    },
                    _ = tokio::time::sleep_until(self.next_check) => {
                        self.check_mdns_only();
                        continue;
                    }
                },
                (Some(inner), None) => tokio::select! {
                    event = inner.next() => (event?, FROM_MDNS),
                    _ = tokio::time::sleep_until(self.next_check) => {
                        self.check_mdns_only();
                        continue;
                    }
                },
                (None, Some(beacon)) => (beacon.next().await?, FROM_BEACON),
                (None, None) => return None,
            };
            let beacon_lost = matches!(event, PeerEvent::Lost(_)) && from == FROM_BEACON;
            if let Some(event) = merge(&mut self.seen, event, from) {
                // Clear mDNS's copy too, so it cannot linger there.
                if let (PeerEvent::Lost(id), true, Some(inner)) = (&event, beacon_lost, &self.inner)
                {
                    inner.verify(*id);
                }
                return Some(event);
            }
        }
    }

    /// Devices that only mDNS sees have no heartbeat: ask after them now
    /// and then, so one that left without a goodbye goes in seconds rather
    /// than when its records run out.
    fn check_mdns_only(&mut self) {
        self.next_check = Instant::now() + MDNS_CHECK_EVERY;
        let Some(inner) = &self.inner else { return };
        for (id, bits) in &self.seen {
            if *bits == FROM_MDNS {
                inner.verify(*id);
            }
        }
    }
}

/// Folds an event from one source into what all sources see: a device is
/// found when any source finds it. It is lost when the last source loses
/// it, or as soon as the beacon loses a device it saw: the beacon asks every
/// few seconds and gives up after 16 seconds, while mDNS keeps a
/// device that left without saying goodbye (switched off its Wi‑Fi, was
/// killed) for as long as its records live, minutes. A device that is still
/// there answers the beacon again and comes straight back.
fn merge(seen: &mut HashMap<DeviceId, u8>, event: PeerEvent, from: u8) -> Option<PeerEvent> {
    match event {
        PeerEvent::Found(peer) => {
            let id = peer.device.id;
            if let Some(bits) = seen.get_mut(&id) {
                *bits |= from;
            } else if seen.len() < MAX_SEEN {
                seen.insert(id, from);
            }
            Some(PeerEvent::Found(peer))
        }
        PeerEvent::Lost(id) => {
            let bits = seen.get_mut(&id)?;
            let heartbeat_stopped = from == FROM_BEACON && *bits & FROM_BEACON != 0;
            *bits &= !from;
            if *bits != 0 && !heartbeat_stopped {
                return None;
            }
            seen.remove(&id);
            Some(PeerEvent::Lost(id))
        }
    }
}

impl MdnsWatcher {
    fn verify(&self, id: DeviceId) {
        for (name, _) in self.instances.iter().filter(|(_, dev)| **dev == id) {
            let _ = self
                .daemon
                .verify(name.clone(), mdns_sd::VERIFY_TIMEOUT_DEFAULT);
        }
    }

    async fn next(&mut self) -> Option<PeerEvent> {
        loop {
            match self.events.recv_async().await.ok()? {
                ServiceEvent::ServiceResolved(service) => {
                    if let Some(peer) = parse(&service)
                        && Some(peer.device.id) != self.me
                    {
                        self.instances
                            .insert(service.get_fullname().to_owned(), peer.device.id);
                        return Some(PeerEvent::Found(peer));
                    }
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    if let Some(id) = self.instances.remove(&fullname)
                        && !self.instances.values().any(|other| *other == id)
                    {
                        return Some(PeerEvent::Lost(id));
                    }
                }
                _ => {}
            }
        }
    }
}

/// Most addresses kept for one device.
pub(crate) const MAX_ADDRS: usize = 8;

fn parse(service: &mdns_sd::ResolvedService) -> Option<Peer> {
    let addrs: Vec<Ipv4Addr> = service.get_addresses_v4().into_iter().collect();
    peer_from(
        |k| service.get_property_val_str(k),
        service.get_port(),
        &addrs,
    )
}

/// A peer from its TXT record (`get` reads a key), port and addresses.
pub(crate) fn peer_from<'a>(
    get: impl Fn(&str) -> Option<&'a str>,
    port: u16,
    ips: &[Ipv4Addr],
) -> Option<Peer> {
    // Devices on other protocol versions are still listed, so sending to
    // one explains that it needs an update instead of it being invisible.
    let version: u16 = get("v")?.parse().ok()?;
    if version == 0 {
        return None;
    }
    let fingerprint = Fingerprint::from_hex(get("fp")?).ok()?;
    let id = DeviceId::from_hex(get("id")?).ok()?;
    if id != fingerprint.device_id() {
        return None;
    }
    let mut addrs: Vec<SocketAddr> = ips
        .iter()
        .filter(|ip| !ip.is_loopback() && !ip.is_link_local())
        .map(|ip| SocketAddr::new(IpAddr::V4(*ip), port))
        .collect();
    addrs.sort();
    addrs.truncate(MAX_ADDRS);
    if addrs.is_empty() {
        return None;
    }
    let mut device = DeviceInfo {
        id,
        name: get("n").unwrap_or("").to_owned(),
        kind: parse_kind(get("t").unwrap_or("")),
        os: parse_os(get("os").unwrap_or("")),
        app_version: String::new(),
    };
    device.sanitize();
    Some(Peer {
        device,
        fingerprint,
        addrs,
        trusted_only: get("vis") == Some("trusted"),
    })
}

pub fn kind_str(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Desktop => "desktop",
        DeviceKind::Mobile => "mobile",
        DeviceKind::Web => "web",
        DeviceKind::Cli => "cli",
    }
}

fn parse_kind(s: &str) -> DeviceKind {
    match s {
        "mobile" => DeviceKind::Mobile,
        "web" => DeviceKind::Web,
        "cli" => DeviceKind::Cli,
        _ => DeviceKind::Desktop,
    }
}

pub fn os_str(os: Os) -> &'static str {
    match os {
        Os::MacOs => "macos",
        Os::Windows => "windows",
        Os::Linux => "linux",
        Os::Android => "android",
        Os::Ios => "ios",
        Os::Other => "other",
    }
}

fn parse_os(s: &str) -> Os {
    match s {
        "macos" => Os::MacOs,
        "windows" => Os::Windows,
        "linux" => Os::Linux,
        "android" => Os::Android,
        "ios" => Os::Ios,
        _ => Os::Other,
    }
}

#[cfg(all(test, target_vendor = "apple"))]
pub(crate) fn test_props(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
) -> Vec<(&'static str, String)> {
    props(device, fingerprint, false)
}

#[cfg(all(test, target_vendor = "apple"))]
pub(crate) fn advertise_mdns_for_test(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
) -> Result<Advertiser> {
    let daemon = ServiceDaemon::new()?;
    let info = service_info(device, fingerprint, port, false)?;
    let fullname = info.get_fullname().to_owned();
    daemon.register(info)?;
    Ok(Advertiser {
        inner: Some(AdInner::Mdns { daemon, fullname }),
        presence: None,
    })
}

#[cfg(all(test, target_vendor = "apple"))]
pub(crate) fn watch_mdns_for_test() -> Result<Watcher> {
    let daemon = ServiceDaemon::new()?;
    let events = daemon.browse(MDNS_SERVICE)?;
    Ok(Watcher {
        inner: Some(WatchInner::Mdns(MdnsWatcher {
            daemon,
            events,
            me: None,
            instances: HashMap::new(),
        })),
        beacon: None,
        seen: HashMap::new(),
        next_check: Instant::now() + MDNS_CHECK_EVERY,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(byte: u8) -> Peer {
        let fingerprint = Fingerprint([byte; 32]);
        Peer {
            device: DeviceInfo {
                id: fingerprint.device_id(),
                name: "Blue Fox".into(),
                kind: DeviceKind::Desktop,
                os: Os::Linux,
                app_version: String::new(),
            },
            fingerprint,
            addrs: vec![SocketAddr::from(([192, 168, 1, 4], 47820))],
            trusted_only: false,
        }
    }

    #[test]
    fn lost_only_when_every_source_loses_it() {
        let mut seen = HashMap::new();
        let p = peer(1);
        let id = p.device.id;
        assert!(merge(&mut seen, PeerEvent::Found(p.clone()), FROM_MDNS).is_some());
        assert!(merge(&mut seen, PeerEvent::Found(p), FROM_BEACON).is_some());
        assert!(merge(&mut seen, PeerEvent::Lost(id), FROM_MDNS).is_none());
        assert!(matches!(
            merge(&mut seen, PeerEvent::Lost(id), FROM_BEACON),
            Some(PeerEvent::Lost(lost)) if lost == id
        ));
        // A loss from a source that never saw the device changes nothing.
        assert!(merge(&mut seen, PeerEvent::Lost(id), FROM_BEACON).is_none());
        assert!(seen.is_empty());
    }

    #[test]
    fn beacon_losing_a_device_wins_over_lingering_mdns() {
        let mut seen = HashMap::new();
        let p = peer(2);
        let id = p.device.id;
        merge(&mut seen, PeerEvent::Found(p.clone()), FROM_MDNS);
        merge(&mut seen, PeerEvent::Found(p.clone()), FROM_BEACON);
        // mDNS still has it cached, but the beacon stopped hearing it.
        assert!(matches!(
            merge(&mut seen, PeerEvent::Lost(id), FROM_BEACON),
            Some(PeerEvent::Lost(lost)) if lost == id
        ));
        assert!(seen.is_empty());
        // mDNS forgetting it later changes nothing.
        assert!(merge(&mut seen, PeerEvent::Lost(id), FROM_MDNS).is_none());
        // Back again: found as before.
        assert!(merge(&mut seen, PeerEvent::Found(p), FROM_BEACON).is_some());
    }
}
