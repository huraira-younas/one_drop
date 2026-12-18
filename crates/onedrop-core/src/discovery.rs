//! mDNS / DNS-SD discovery: advertise this device and find peers on the LAN.
//!
//! Service type `_onedrop._udp.local.`; the TXT record carries the protocol
//! version, device id, name, kind, OS and certificate fingerprint, so a peer
//! found here can be connected to with its fingerprint pinned.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use onedrop_proto::{
    DeviceId, DeviceInfo, DeviceKind, Fingerprint, MDNS_SERVICE, Os, PROTOCOL_VERSION,
};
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
    inner: AdInner,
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
            AdInner::Mdns { daemon, fullname } => {
                let _ = daemon.unregister(fullname);
                let _ = daemon.shutdown();
            }
            // Withdraws itself when dropped.
            #[cfg(target_vendor = "apple")]
            AdInner::Bonjour(_) => {}
        }
    }
}

/// Starts advertising `device` on all interfaces at `port`.
pub fn advertise(device: &DeviceInfo, fingerprint: &Fingerprint, port: u16) -> Result<Advertiser> {
    advertise_with(device, fingerprint, port, false)
}

/// Like [`advertise`]; `trusted_only` asks browsers that do not trust this
/// device to leave it out of their lists.
pub fn advertise_with(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
    trusted_only: bool,
) -> Result<Advertiser> {
    Ok(Advertiser {
        inner: start_ad(device, fingerprint, port, trusted_only)?,
    })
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
        match &mut self.inner {
            AdInner::Mdns {
                daemon,
                fullname: old,
            } => {
                let info = service_info(device, fingerprint, port, trusted_only)?;
                let fullname = info.get_fullname().to_owned();
                if fullname != *old {
                    let _ = daemon.unregister(old);
                }
                daemon.register(info).context("registering mDNS service")?;
                *old = fullname;
            }
            #[cfg(target_vendor = "apple")]
            AdInner::Bonjour(ad) => {
                // Withdrawn first, so the new record does not clash with the
                // old one's name. Browsers see it leave and come back.
                drop(ad.take());
                self.inner = start_ad(device, fingerprint, port, trusted_only)?;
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

/// Listens for `duration` and returns the peers found, excluding `me`.
pub async fn browse(duration: Duration, me: Option<DeviceId>) -> Result<Vec<Peer>> {
    #[cfg(target_vendor = "apple")]
    if system_bonjour() {
        let mut peers = crate::bonjour::browse(duration, me).await?;
        peers.sort_by(|a, b| a.device.name.cmp(&b.device.name));
        return Ok(peers);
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
            peers
                .entry(peer.device.id)
                .and_modify(|known| {
                    for addr in &peer.addrs {
                        if !known.addrs.contains(addr) {
                            known.addrs.push(*addr);
                        }
                    }
                })
                .or_insert(peer);
        }
    }
    let _ = daemon.shutdown();
    let mut peers: Vec<Peer> = peers.into_values().collect();
    peers.sort_by(|a, b| a.device.name.cmp(&b.device.name));
    Ok(peers)
}

/// Browses until dropped, reporting peers as they come and go.
pub struct Watcher {
    inner: WatchInner,
}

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
    #[cfg(target_vendor = "apple")]
    if system_bonjour() {
        return Ok(Watcher {
            inner: WatchInner::Bonjour(crate::bonjour::watch(me)?),
        });
    }
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
    let events = daemon.browse(MDNS_SERVICE)?;
    Ok(Watcher {
        inner: WatchInner::Mdns(MdnsWatcher {
            daemon,
            events,
            me,
            instances: HashMap::new(),
        }),
    })
}

impl Watcher {
    /// The next change, or `None` once discovery has stopped.
    pub async fn next(&mut self) -> Option<PeerEvent> {
        match &mut self.inner {
            WatchInner::Mdns(w) => w.next().await,
            #[cfg(target_vendor = "apple")]
            WatchInner::Bonjour(w) => w.next().await,
        }
    }
}

impl MdnsWatcher {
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
const MAX_ADDRS: usize = 8;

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
        inner: AdInner::Mdns { daemon, fullname },
    })
}

#[cfg(all(test, target_vendor = "apple"))]
pub(crate) fn watch_mdns_for_test() -> Result<Watcher> {
    let daemon = ServiceDaemon::new()?;
    let events = daemon.browse(MDNS_SERVICE)?;
    Ok(Watcher {
        inner: WatchInner::Mdns(MdnsWatcher {
            daemon,
            events,
            me: None,
            instances: HashMap::new(),
        }),
    })
}
