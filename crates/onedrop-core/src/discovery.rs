//! mDNS / DNS-SD discovery: advertise this device and find peers on the LAN.
//!
//! Service type `_onedrop._udp.local.`; the TXT record carries the protocol
//! version, device id, name, kind, OS and certificate fingerprint, so a peer
//! found here can be connected to with its fingerprint pinned.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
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

/// Keeps this device advertised until dropped.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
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
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
    let info = service_info(device, fingerprint, port, trusted_only)?;
    let fullname = info.get_fullname().to_owned();
    daemon.register(info).context("registering mDNS service")?;
    Ok(Advertiser { daemon, fullname })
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
        let info = service_info(device, fingerprint, port, trusted_only)?;
        let fullname = info.get_fullname().to_owned();
        if fullname != self.fullname {
            let _ = self.daemon.unregister(&self.fullname);
        }
        self.daemon
            .register(info)
            .context("registering mDNS service")?;
        self.fullname = fullname;
        Ok(())
    }
}

fn service_info(
    device: &DeviceInfo,
    fingerprint: &Fingerprint,
    port: u16,
    trusted_only: bool,
) -> Result<ServiceInfo> {
    let id = device.id.to_hex();
    let instance = format!("{} {}", device.name, &id[..6]);
    let host = format!("onedrop-{}.local.", &id[..12]);
    let props: HashMap<String, String> = [
        ("v", PROTOCOL_VERSION.to_string()),
        ("id", id),
        ("n", device.name.clone()),
        ("t", kind_str(device.kind).to_owned()),
        ("os", os_str(device.os).to_owned()),
        ("fp", fingerprint.to_hex()),
        (
            "vis",
            if trusted_only { "trusted" } else { "all" }.to_owned(),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    Ok(ServiceInfo::new(MDNS_SERVICE, &instance, &host, "", port, props)?.enable_addr_auto())
}

/// Listens for `duration` and returns the peers found, excluding `me`.
pub async fn browse(duration: Duration, me: Option<DeviceId>) -> Result<Vec<Peer>> {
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
    daemon: ServiceDaemon,
    events: mdns_sd::Receiver<ServiceEvent>,
    me: Option<DeviceId>,
    /// mDNS instance name to device; one device can briefly have two
    /// instances while it renames itself.
    instances: HashMap<String, DeviceId>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(MDNS_SERVICE);
        let _ = self.daemon.shutdown();
    }
}

/// Starts browsing for peers, leaving out `me`.
pub fn watch(me: Option<DeviceId>) -> Result<Watcher> {
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
    let events = daemon.browse(MDNS_SERVICE)?;
    Ok(Watcher {
        daemon,
        events,
        me,
        instances: HashMap::new(),
    })
}

impl Watcher {
    /// The next change, or `None` once the mDNS daemon has stopped.
    pub async fn next(&mut self) -> Option<PeerEvent> {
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
    // Devices on other protocol versions are still listed, so sending to
    // one explains that it needs an update instead of it being invisible.
    let version: u16 = service.get_property_val_str("v")?.parse().ok()?;
    if version == 0 {
        return None;
    }
    let fingerprint = Fingerprint::from_hex(service.get_property_val_str("fp")?).ok()?;
    let id = DeviceId::from_hex(service.get_property_val_str("id")?).ok()?;
    if id != fingerprint.device_id() {
        return None;
    }
    let port = service.get_port();
    let mut addrs: Vec<SocketAddr> = service
        .get_addresses_v4()
        .into_iter()
        .filter(|ip| !ip.is_loopback() && !ip.is_link_local())
        .map(|ip| SocketAddr::new(IpAddr::V4(ip), port))
        .collect();
    addrs.sort();
    addrs.truncate(MAX_ADDRS);
    if addrs.is_empty() {
        return None;
    }
    let mut device = DeviceInfo {
        id,
        name: service.get_property_val_str("n").unwrap_or("").to_owned(),
        kind: parse_kind(service.get_property_val_str("t").unwrap_or("")),
        os: parse_os(service.get_property_val_str("os").unwrap_or("")),
        app_version: String::new(),
    };
    device.sanitize();
    Some(Peer {
        device,
        fingerprint,
        addrs,
        trusted_only: service.get_property_val_str("vis") == Some("trusted"),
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
