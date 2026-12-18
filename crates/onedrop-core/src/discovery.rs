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
    let daemon = ServiceDaemon::new().context("starting mDNS")?;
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
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    let info =
        ServiceInfo::new(MDNS_SERVICE, &instance, &host, "", port, props)?.enable_addr_auto();
    let fullname = info.get_fullname().to_owned();
    daemon.register(info).context("registering mDNS service")?;
    Ok(Advertiser { daemon, fullname })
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

fn parse(service: &mdns_sd::ResolvedService) -> Option<Peer> {
    if service.get_property_val_str("v")? != PROTOCOL_VERSION.to_string() {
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
    if addrs.is_empty() {
        return None;
    }
    Some(Peer {
        device: DeviceInfo {
            id,
            name: service
                .get_property_val_str("n")
                .unwrap_or("Unknown")
                .to_owned(),
            kind: parse_kind(service.get_property_val_str("t").unwrap_or("")),
            os: parse_os(service.get_property_val_str("os").unwrap_or("")),
            app_version: String::new(),
        },
        fingerprint,
        addrs,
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
