//! Events the engine reports to the UI or CLI.

use std::path::PathBuf;

use onedrop_proto::{DeviceInfo, Fingerprint, Offer, TransferId};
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
    },
    /// A peer wants to send something. Answer through `respond`; dropping it
    /// declines.
    IncomingOffer {
        peer: DeviceInfo,
        fingerprint: Fingerprint,
        offer: Offer,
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
