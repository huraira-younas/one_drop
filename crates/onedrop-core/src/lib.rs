//! One Drop engine.
//!
//! - [`identity`]: the device keypair and certificate fingerprint.
//! - [`net`]: QUIC endpoints with fingerprint-pinned mutual TLS.
//! - [`send`] / [`receive`]: the transfer engine (parallel chunk streams,
//!   per-chunk BLAKE3, resume journal, atomic finalize).
//! - [`discovery`]: advertising and browsing (mDNS and the beacon together).
//! - [`beacon`]: the LAN beacon, which finds devices where mDNS does not reach.
//! - [`events`]: what the UI or CLI hears about.
//!
//! Protocol details live in `docs/PROTOCOL.md` and the `onedrop-proto` crate.

pub mod beacon;
#[cfg(target_vendor = "apple")]
mod bonjour;
pub mod discovery;
pub mod events;
pub mod identity;
pub mod net;
pub mod receive;
pub mod send;
pub mod webinbox;

mod fsio;
mod journal;
mod tls;

pub use events::{Direction, Event, EventRx, EventTx};
pub use identity::Identity;
pub use onedrop_proto as proto;

use onedrop_proto::{DeviceId, DeviceInfo, DeviceKind, Os};

/// Version of this app, sent in `Hello`.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The OS this build runs on.
pub fn current_os() -> Os {
    if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(target_os = "windows") {
        Os::Windows
    } else if cfg!(target_os = "android") {
        Os::Android
    } else if cfg!(target_os = "ios") {
        Os::Ios
    } else if cfg!(target_os = "linux") {
        Os::Linux
    } else {
        Os::Other
    }
}

/// How this device describes itself to peers.
pub fn local_device_info(identity: &Identity, name: Option<&str>, kind: DeviceKind) -> DeviceInfo {
    let id = identity.device_id();
    DeviceInfo {
        id,
        name: name.map_or_else(|| friendly_name(&id), str::to_owned),
        kind,
        os: current_os(),
        app_version: APP_VERSION.to_owned(),
    }
}

/// A stable, human-friendly default name such as "Blue Fox", derived from the
/// device id.
pub fn friendly_name(id: &DeviceId) -> String {
    const ADJECTIVES: &[&str] = &[
        "Blue", "Red", "Green", "Golden", "Silver", "Swift", "Quiet", "Brave", "Calm", "Bright",
        "Lucky", "Happy", "Clever", "Gentle", "Bold", "Misty",
    ];
    const ANIMALS: &[&str] = &[
        "Fox", "Panda", "Falcon", "Otter", "Tiger", "Dolphin", "Owl", "Wolf", "Koala", "Lynx",
        "Eagle", "Hawk", "Bear", "Deer", "Seal", "Crane",
    ];
    let adjective = ADJECTIVES[usize::from(id.0[0]) % ADJECTIVES.len()];
    let animal = ANIMALS[usize::from(id.0[1]) % ANIMALS.len()];
    format!("{adjective} {animal}")
}
