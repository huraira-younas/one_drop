//! Events the engine reports to the UI or CLI.

use std::path::PathBuf;

use onedrop_proto::{DeviceInfo, Fingerprint, TransferId};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Send,
    Receive,
}

#[derive(Debug)]
pub enum Event {
    /// The TLS handshake and `Hello` exchange with a peer succeeded.
    Connected {
        peer: DeviceInfo,
        fingerprint: Fingerprint,
        direction: Direction,
        /// The 6-digit verification code for this connection.
        code: u32,
    },
    /// Sending to a device whose certificate is not known yet: the user
    /// should check that the other screen shows `code`, and answer through
    /// `respond`. Nothing about the transfer has been sent yet. Only when
    /// [`crate::send::SendOptions::confirm`] is set; dropping `respond`
    /// cancels.
    ConfirmCode {
        peer: DeviceInfo,
        fingerprint: Fingerprint,
        code: u32,
        respond: oneshot::Sender<bool>,
    },
    /// A connection from a peer ended (receiving side), with or without an
    /// offer. Lets a UI drop the code it showed for it.
    Disconnected {
        fingerprint: Fingerprint,
    },
    /// The sender of an offer still waiting for an answer went away; the
    /// question can be closed.
    OfferWithdrawn {
        transfer_id: TransferId,
    },
    /// A peer wants to send something. Answer through `respond`; dropping it
    /// declines.
    IncomingOffer {
        peer: DeviceInfo,
        fingerprint: Fingerprint,
        offer: OfferSummary,
        /// The 6-digit verification code for this connection.
        code: u32,
        respond: oneshot::Sender<bool>,
    },
    TextReceived {
        peer: DeviceInfo,
        text: String,
    },
    TransferStarted {
        transfer_id: TransferId,
        direction: Direction,
        peer: DeviceInfo,
        total_bytes: u64,
        /// Bytes the receiver already had from an earlier, interrupted try.
        resumed_bytes: u64,
    },
    Progress {
        transfer_id: TransferId,
        direction: Direction,
        bytes_done: u64,
        total_bytes: u64,
    },
    FileSaved {
        transfer_id: TransferId,
        path: PathBuf,
    },
    TransferFinished {
        transfer_id: TransferId,
        direction: Direction,
        result: Result<(), String>,
    },
}

/// What an incoming offer holds, for asking the user. Names are already
/// sanitized, as they will be saved.
#[derive(Debug, Clone)]
pub struct OfferSummary {
    pub transfer_id: TransferId,
    pub content: OfferContent,
}

#[derive(Debug, Clone)]
pub enum OfferContent {
    Text(String),
    Files {
        /// Top-level names, sorted; at most [`SUMMARY_NAMES`] of them.
        tops: Vec<String>,
        /// How many top-level items there are in all.
        top_count: usize,
        /// The only top-level item is a folder.
        folder: bool,
        files: u64,
        total_bytes: u64,
        /// The first entries as (path, size, is folder), for listings.
        sample: Vec<(String, u64, bool)>,
        entries: usize,
    },
}

/// Most names an [`OfferSummary`] keeps.
pub const SUMMARY_NAMES: usize = 10;

pub type EventTx = mpsc::UnboundedSender<Event>;
pub type EventRx = mpsc::UnboundedReceiver<Event>;

/// A new event channel.
pub fn channel() -> (EventTx, EventRx) {
    mpsc::unbounded_channel()
}

/// Sends an event, ignoring a listener that went away.
pub(crate) fn emit(tx: &EventTx, event: Event) {
    let _ = tx.send(event);
}
