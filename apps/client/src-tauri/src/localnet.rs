//! Whether macOS lets One Drop reach the local network.
//!
//! Since macOS 15 an app needs the user's OK ("Local Network" in Privacy &
//! Security) before it may talk to devices on the local network. Without it
//! mDNS finds nothing and nobody finds us, with no error anywhere. There is no
//! API to read that setting; Apple's advice is to try and look at the error.
//! So this sends one byte to the mDNS multicast group, on the discard port
//! (9) where nobody listens: a blocked app gets `EHOSTUNREACH` straight away.
//! While the user has not decided yet, the same send makes macOS ask them.
//!
//! Unicast to the router and to the subnet's broadcast address are let
//! through even when blocked, so they cannot be used to tell.

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

/// `EHOSTUNREACH` on macOS and iOS.
const EHOSTUNREACH: i32 = 65;
/// The mDNS group, at the discard port: what discovery needs, and harmless.
const PROBE: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(224, 0, 0, 251), 9);

/// `Some(true)` when macOS blocks this app from the local network,
/// `Some(false)` when it does not, `None` when it cannot tell (for example
/// with no private network to be on).
pub fn blocked() -> Option<bool> {
    let addrs = local_v4();
    if !on_private_network(&addrs) {
        tracing::debug!("local network probe: no private subnet in {addrs:?}");
        return None;
    }
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    let sent = socket.send_to(&[0], PROBE);
    tracing::debug!("local network probe: {sent:?}");
    match sent {
        Ok(_) => Some(false),
        Err(err) if err.raw_os_error() == Some(EHOSTUNREACH) => Some(true),
        Err(_) => None,
    }
}

/// This device's IPv4 addresses with their prefix lengths, from interfaces
/// that are up and are not loopback or point-to-point (VPN tunnels).
fn local_v4() -> Vec<(Ipv4Addr, u8)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_p2p && i.oper_status == if_addrs::IfOperStatus::Up)
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) => Some((v4.ip, v4.prefixlen)),
            if_addrs::IfAddr::V6(_) => None,
        })
        .collect()
}

/// On a home or office network: a private address on a subnet with room for
/// other devices.
fn on_private_network(addrs: &[(Ipv4Addr, u8)]) -> bool {
    addrs
        .iter()
        .any(|(ip, prefix)| ip.is_private() && (8..=30).contains(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    #[test]
    fn private_subnets_count() {
        assert!(on_private_network(&[(ip("192.168.1.8"), 24)]));
        assert!(on_private_network(&[(ip("10.20.30.40"), 16)]));
        assert!(on_private_network(&[
            (ip("8.8.8.8"), 24),
            (ip("172.16.4.9"), 20)
        ]));
    }

    #[test]
    fn loopback_public_and_single_hosts_do_not() {
        assert!(!on_private_network(&[]));
        assert!(!on_private_network(&[(ip("127.0.0.1"), 8)]));
        assert!(!on_private_network(&[(ip("8.8.8.8"), 24)]));
        assert!(!on_private_network(&[(ip("192.168.1.8"), 32)]));
        assert!(!on_private_network(&[(ip("100.64.0.5"), 10)]));
    }
}
