//! What the UI sees. Everything here is serialized to JSON for the webview,
//! in camelCase to match the TypeScript types in `src/types.ts`.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The whole app state, sent to the UI as the `state` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub me: Me,
    pub settings: SettingsView,
    pub peers: Vec<PeerView>,
    /// Newest first: live transfers and history together.
    pub items: Vec<Item>,
    pub network: NetworkView,
    /// Devices connecting to this one right now that may ask the user to
    /// compare the code first.
    pub pairing: Vec<PairingView>,
    /// What another app shared with One Drop, waiting for a device.
    pub shared: Option<SharedView>,
    /// The last `onedrop://` link the system opened One Drop with.
    pub opened_link: Option<OpenedLink>,
}

/// What came of an `onedrop://` link, for the UI to show once.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedLink {
    /// Changes with every link, so the UI reacts to each one once.
    pub id: u32,
    /// The device the link points to, now on the list.
    pub peer_id: Option<String>,
    pub error: Option<String>,
}

/// Something another app shared with One Drop.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedView {
    /// Changes when another share replaces it, so a tap meant for one
    /// cannot send the other.
    pub id: u32,
    /// "photo.jpg", "3 files", "a link" or "a text".
    pub label: String,
    /// File names, or the start of the text, so the user sees what goes.
    pub lines: Vec<String>,
}

/// A device connecting to this one whose user may be comparing the code.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub peer_id: String,
    pub peer_name: String,
    pub code: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    pub id: String,
    pub name: String,
    pub os: &'static str,
    pub kind: &'static str,
    /// The first 16 hex digits, grouped by four, for people to compare.
    pub fingerprint: String,
    /// `ip:port` for each LAN address.
    pub addresses: Vec<String>,
    pub version: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub name: String,
    pub appearance: Appearance,
    pub visibility: Visibility,
    pub auto_accept: bool,
    pub save_dir: String,
    pub trusted: Vec<TrustedDevice>,
    pub check_updates: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerView {
    pub id: String,
    pub name: String,
    pub os: &'static str,
    pub kind: &'static str,
    pub addrs: Vec<String>,
    pub trusted: bool,
    /// Added by IP address rather than found on the network.
    pub manual: bool,
    /// Not trusted, yet named like a trusted device.
    pub name_clash: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkView {
    /// Listening for transfers.
    pub listening: bool,
    /// Browsing for devices works.
    pub discovery: bool,
    /// macOS is blocking One Drop from the local network (Privacy & Security
    /// › Local Network is off for it, or the user has not answered yet).
    pub local_network_blocked: bool,
    pub problem: Option<String>,
}

/// Saved to `settings.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// `None` uses the friendly default name.
    pub name: Option<String>,
    pub appearance: Appearance,
    pub visibility: Visibility,
    pub auto_accept: bool,
    /// `None` uses Downloads/One Drop.
    pub save_dir: Option<PathBuf>,
    pub trusted: Vec<TrustedDevice>,
    /// Desktop only: look for a new version on GitHub now and then.
    pub check_updates: bool,
    /// Ids of devices whose code the user compared when sending to them, so
    /// later sends need not ask again.
    pub verified: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: None,
            appearance: Appearance::System,
            visibility: Visibility::Everyone,
            auto_accept: true,
            save_dir: None,
            trusted: Vec::new(),
            check_updates: true,
            verified: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Everyone,
    Trusted,
    Hidden,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedDevice {
    pub id: String,
    pub name: String,
    pub os: String,
    pub kind: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Out,
    In,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Folder,
    /// Several files or folders at once.
    Files,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Outgoing: reaching the other device.
    Connecting,
    /// Outgoing: waiting for the other device to accept.
    Asking,
    /// Incoming: waiting for this user to accept.
    Waiting,
    Active,
    /// Outgoing, stopped by this user; can resume.
    Paused,
    /// The connection dropped; what arrived is kept and the transfer can
    /// continue where it stopped.
    Interrupted,
    Failed,
    Done,
    Declined,
    Cancelled,
}

impl Status {
    /// Still on the Transfers screen rather than in History.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Connecting
                | Self::Asking
                | Self::Waiting
                | Self::Active
                | Self::Paused
                | Self::Interrupted
        )
    }

    /// Data may be moving or about to.
    pub fn is_running(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Asking | Self::Waiting | Self::Active
        )
    }
}

/// One transfer, live or finished. Saved to `history.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// Incoming: the transfer id in hex. Outgoing: an id of our own, kept
    /// across resumes.
    pub id: String,
    pub dir: Dir,
    pub kind: Kind,
    /// File or folder name, "3 items", or the start of the text.
    pub name: String,
    /// Files inside, when known; 0 otherwise.
    pub count: u32,
    pub text: Option<String>,
    pub peer_id: String,
    pub peer_name: String,
    pub total_bytes: u64,
    pub done_bytes: u64,
    /// Bytes the receiver already had from an earlier try.
    pub resumed_bytes: u64,
    /// Bytes per second, smoothed; 0 when idle.
    pub speed: f64,
    pub status: Status,
    pub error: Option<String>,
    /// Six-digit verification code while the two devices are deciding.
    pub code: Option<String>,
    /// Unix ms of the last status change.
    pub at: u64,
    /// Outgoing: what the user picked, so a paused send can resume.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<PathBuf>,
    /// Incoming: the saved file, or the top folder, to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<PathBuf>,
    /// Incoming, while deciding: the start of the sender's fingerprint.
    #[serde(default)]
    pub peer_fingerprint: Option<String>,
    /// Incoming: the sender is a trusted device.
    #[serde(default)]
    pub peer_trusted: bool,
    /// Incoming: the sender is not trusted but has a trusted device's name.
    #[serde(default)]
    pub name_clash: bool,
    /// Outgoing: waiting for this user to check that the other screen
    /// shows `code`.
    #[serde(default)]
    pub confirm: bool,
}
