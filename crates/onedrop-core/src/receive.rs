//! Receiving: accept connections, ask the user, write chunks, verify, resume.
//!
//! Each accepted file is written to `<save dir>/.onedrop-partial/<key>.part`
//! with a sidecar journal. When every chunk is stored and the sender's root
//! hash matches, the file is fsynced and renamed to its final name, so a
//! half-written file never appears under its real name.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use onedrop_proto::chunk::{chunk_count, chunk_hash, chunk_len, chunk_offset, root_hash};
use onedrop_proto::path::{sanitize_component, sanitize_rel_path};
use onedrop_proto::resume::resume_key;
use onedrop_proto::{
    Accept, AcceptFile, Cancel, CancelReason, ChunkBitmap, ChunkHeader, ChunkNack, ChunkRange,
    Control, Decline, DeclineReason, DeviceId, DeviceInfo, EntryKind, ErrorCode, ErrorMsg,
    FileResult, Fingerprint, MAX_CHUNK_HEADER_FRAME, OfferEntry, OfferPayload, STREAM_KIND_DATA,
    TransferId,
};
use quinn::{Connection, Endpoint, RecvStream, VarInt};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};
use tokio::task::{JoinSet, spawn_blocking};

use crate::events::{Direction, Event, EventTx, OfferContent, OfferSummary, SUMMARY_NAMES, emit};
use crate::fsio::{
    create_unique_dir, dir_identity, hex, make_dirs, mark_downloaded, read_exact_at, rename_unique,
    write_all_at,
};
use crate::journal;
use crate::net::{
    CLOSE_BUSY, CLOSE_DECLINED, CLOSE_DONE, CLOSE_ERROR, CLOSE_SUPERSEDED, handshake_as_receiver,
    kind, open_data_flow, peer_fingerprint, peer_text, read_control, read_control_budgeted,
    read_frame, write_control,
};

/// Folder inside the save folder that holds partial downloads.
pub const PARTIAL_DIR: &str = ".onedrop-partial";

/// How long to wait for the user to accept or decline.
const DECISION_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Extra free space to keep on the disk beyond what a transfer needs.
pub(crate) const SPACE_MARGIN: u64 = 64 << 20;

/// How long a new connection has for the TLS handshake.
const TLS_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a new connection has to finish `Hello` and pairing.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a sender has, after pairing, to deliver its offer. It may be
/// waiting for its user to compare the verification code first.
const OFFER_READ_TIMEOUT: Duration =
    Duration::from_secs(crate::send::CONFIRM_TIMEOUT.as_secs() + 15);

/// TLS handshakes at once, in all and from one address. Before the
/// handshake nobody is known, so this applies to everyone, but only for a
/// few seconds. Further connections are refused until a slot frees up.
const MAX_HANDSHAKES: usize = 64;
const MAX_HANDSHAKES_PER_IP: usize = 8;

/// Connections from devices that are not trusted, in all and from one
/// address, after the handshake. Trusted devices do not count, so strangers
/// cannot lock them out.
const MAX_STRANGERS: usize = 24;
const MAX_STRANGERS_PER_IP: usize = 6;

/// Offers from devices that are not trusted, waiting for the user at once.
/// Further ones are declined as busy. (Each device has one connection at a
/// time, so one device has at most one waiting offer.)
const MAX_PENDING: usize = 4;

/// MiB of offer frames being read at once, over all connections.
const OFFER_READ_BUDGET_MIB: usize = 64;

/// Partial downloads nobody resumed for this long are deleted.
pub const STALE_PARTIAL_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub struct ReceiverConfig {
    pub save_dir: PathBuf,
    pub device: DeviceInfo,
    /// This device's certificate fingerprint, for the verification code.
    pub fingerprint: Fingerprint,
}

/// Accepts incoming transfers on an endpoint.
pub struct Receiver {
    endpoint: Endpoint,
    ctx: Arc<Ctx>,
}

struct Ctx {
    save_dir: RwLock<PathBuf>,
    device: RwLock<DeviceInfo>,
    fingerprint: Fingerprint,
    events: EventTx,
    /// One live connection per peer device; a new one replaces the old.
    peers: Mutex<HashMap<DeviceId, PeerSlot>>,
    /// Transfers that are moving data, so the user can stop one.
    active: Mutex<HashMap<TransferId, ActiveTransfer>>,
    /// Open connections, in all and per address.
    handshakes: Arc<Limiter>,
    strangers: Arc<Limiter>,
    /// Offers from untrusted devices waiting for the user.
    pending: AtomicUsize,
    /// Bytes that accepted transfers still have to write, so two transfers
    /// do not both count the same free space.
    reserved: Arc<AtomicU64>,
    offer_budget: Semaphore,
    /// Devices the user trusts; they skip the limits above.
    trusted: RwLock<HashSet<DeviceId>>,
}

/// Caps connections, in all and per address.
struct Limiter {
    max_total: usize,
    max_per_ip: usize,
    used: Mutex<Admission>,
}

#[derive(Default)]
struct Admission {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

impl Limiter {
    fn new(max_total: usize, max_per_ip: usize) -> Arc<Self> {
        Arc::new(Self {
            max_total,
            max_per_ip,
            used: Mutex::new(Admission::default()),
        })
    }

    fn admit(self: &Arc<Self>, ip: IpAddr) -> Option<Admitted> {
        let mut a = self.used.lock().expect("admission lock");
        let from_ip = a.per_ip.get(&ip).copied().unwrap_or(0);
        if a.total >= self.max_total || from_ip >= self.max_per_ip {
            return None;
        }
        a.total += 1;
        *a.per_ip.entry(ip).or_default() += 1;
        Some(Admitted {
            limiter: self.clone(),
            ip,
        })
    }
}

/// A connection slot; frees itself when dropped.
struct Admitted {
    limiter: Arc<Limiter>,
    ip: IpAddr,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        let mut a = self.limiter.used.lock().expect("admission lock");
        a.total -= 1;
        if let Some(n) = a.per_ip.get_mut(&self.ip) {
            *n -= 1;
            if *n == 0 {
                a.per_ip.remove(&self.ip);
            }
        }
    }
}

/// A place in the queue of offers waiting for the user; frees itself when
/// dropped.
struct PendingSlot<'a> {
    ctx: &'a Ctx,
}

impl Drop for PendingSlot<'_> {
    fn drop(&mut self) {
        self.ctx.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Free space set aside for the bytes one transfer still has to write.
/// Shrinks as data lands and gives the rest back when dropped.
struct Reservation {
    pool: Arc<AtomicU64>,
    left: AtomicU64,
}

impl Reservation {
    /// `n` more bytes are on disk.
    fn consume(&self, n: u64) {
        let mut left = self.left.load(Ordering::Acquire);
        loop {
            let take = left.min(n);
            match self.left.compare_exchange_weak(
                left,
                left - take,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.pool.fetch_sub(take, Ordering::AcqRel);
                    return;
                }
                Err(now) => left = now,
            }
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.pool.fetch_sub(*self.left.get_mut(), Ordering::AcqRel);
    }
}

struct ActiveTransfer {
    conn: Connection,
    ctl: mpsc::UnboundedSender<Control>,
}

impl Ctx {
    fn save_dir(&self) -> PathBuf {
        self.save_dir.read().expect("save_dir lock").clone()
    }

    fn device(&self) -> DeviceInfo {
        self.device.read().expect("device lock").clone()
    }

    fn reserve_pending(&self) -> Option<PendingSlot<'_>> {
        let mut n = self.pending.load(Ordering::Acquire);
        loop {
            if n >= MAX_PENDING {
                return None;
            }
            match self
                .pending
                .compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(PendingSlot { ctx: self }),
                Err(now) => n = now,
            }
        }
    }

    /// Sets `bytes` aside and returns the reservation, plus what other
    /// transfers had set aside before it.
    fn reserve_space(&self, bytes: u64) -> (Reservation, u64) {
        let others = self.reserved.fetch_add(bytes, Ordering::AcqRel);
        let r = Reservation {
            pool: self.reserved.clone(),
            left: AtomicU64::new(bytes),
        };
        (r, others)
    }

    fn is_trusted(&self, fp: &Fingerprint) -> bool {
        self.trusted
            .read()
            .expect("trusted lock")
            .contains(&fp.device_id())
    }
}

struct PeerSlot {
    lock: Arc<tokio::sync::Mutex<()>>,
    current: Option<Connection>,
}

impl Receiver {
    pub fn new(endpoint: Endpoint, config: ReceiverConfig, events: EventTx) -> Self {
        Self {
            endpoint,
            ctx: Arc::new(Ctx {
                save_dir: RwLock::new(config.save_dir),
                device: RwLock::new(config.device),
                fingerprint: config.fingerprint,
                events,
                peers: Mutex::new(HashMap::new()),
                active: Mutex::new(HashMap::new()),
                handshakes: Limiter::new(MAX_HANDSHAKES, MAX_HANDSHAKES_PER_IP),
                strangers: Limiter::new(MAX_STRANGERS, MAX_STRANGERS_PER_IP),
                pending: AtomicUsize::new(0),
                reserved: Arc::new(AtomicU64::new(0)),
                offer_budget: Semaphore::new(OFFER_READ_BUDGET_MIB),
                trusted: RwLock::new(HashSet::new()),
            }),
        }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Where later transfers are saved; transfers already running keep
    /// their folder.
    pub fn set_save_dir(&self, dir: PathBuf) {
        *self.ctx.save_dir.write().expect("save_dir lock") = dir;
    }

    /// How this device introduces itself to later connections.
    pub fn set_device(&self, device: DeviceInfo) {
        *self.ctx.device.write().expect("device lock") = device;
    }

    /// The devices the user trusts. Their connections and offers skip the
    /// limits meant for strangers, so a crowd of those cannot lock them out.
    pub fn set_trusted(&self, trusted: impl IntoIterator<Item = DeviceId>) {
        *self.ctx.trusted.write().expect("trusted lock") = trusted.into_iter().collect();
    }

    /// Stops a transfer that is receiving data: tells the sender, then
    /// closes the connection. What already arrived stays, so the sender can
    /// resume later. Returns false if no such transfer is running.
    pub fn cancel(&self, transfer_id: TransferId) -> bool {
        let Some(active) = self
            .ctx
            .active
            .lock()
            .expect("active lock")
            .remove(&transfer_id)
        else {
            return false;
        };
        let _ = active.ctl.send(Control::Cancel(Cancel {
            transfer_id,
            reason: CancelReason::User,
        }));
        tokio::spawn(async move {
            // Give the control writer a moment to deliver the Cancel.
            tokio::time::sleep(Duration::from_millis(300)).await;
            active
                .conn
                .close(VarInt::from_u32(CLOSE_ERROR), b"cancelled by the receiver");
        });
        true
    }

    /// Accepts connections until the endpoint is closed.
    pub async fn run(&self) {
        while let Some(incoming) = self.endpoint.accept().await {
            // First make the sender show that it receives at its address
            // (one extra round trip), so packets with made-up addresses
            // cannot take the connection slots below.
            if !incoming.remote_address_validated() {
                if incoming.may_retry() {
                    let _ = incoming.retry();
                } else {
                    incoming.refuse();
                }
                continue;
            }
            let ip = incoming.remote_address().ip();
            let Some(admitted) = self.ctx.handshakes.admit(ip) else {
                tracing::info!(%ip, "too many connections, refusing one");
                incoming.refuse();
                continue;
            };
            let ctx = self.ctx.clone();
            tokio::spawn(async move {
                // Failed transfers are already reported as events; dropped
                // links are routine on Wi-Fi, so this is not a warning.
                if let Err(err) = handle_incoming(incoming, ctx, admitted).await {
                    tracing::info!("incoming connection ended: {err:#}");
                }
            });
        }
    }
}

async fn handle_incoming(
    incoming: quinn::Incoming,
    ctx: Arc<Ctx>,
    admitted: Admitted,
) -> Result<()> {
    let ip = incoming.remote_address().ip();
    let connecting = incoming.accept().context("handshake failed")?;
    let conn = tokio::time::timeout(TLS_TIMEOUT, connecting)
        .await
        .map_err(|_| anyhow::anyhow!("the TLS handshake took too long"))?
        .context("handshake failed")?;
    drop(admitted);
    let peer_fp = peer_fingerprint(&conn)?;
    let peer_id = peer_fp.device_id();
    // Now the device is known. Trusted ones go ahead; strangers share a
    // limited number of places.
    let _stranger = if ctx.is_trusted(&peer_fp) {
        None
    } else {
        let Some(slot) = ctx.strangers.admit(ip) else {
            conn.close(
                VarInt::from_u32(CLOSE_BUSY),
                b"the receiver is busy; try again in a moment",
            );
            bail!("too many connections from devices that are not trusted");
        };
        Some(slot)
    };

    // If this peer already has a connection (it reconnected after a drop),
    // close the old one and wait until its session has released its files.
    let lock = {
        let mut peers = ctx.peers.lock().expect("peers lock");
        let slot = peers.entry(peer_id).or_insert_with(|| PeerSlot {
            lock: Arc::new(tokio::sync::Mutex::new(())),
            current: None,
        });
        if let Some(old) = slot.current.replace(conn.clone()) {
            old.close(
                VarInt::from_u32(CLOSE_SUPERSEDED),
                b"superseded by a new connection",
            );
        }
        slot.lock.clone()
    };
    let guard = lock.lock_owned().await;

    let result = session(&conn, peer_fp, &ctx).await;
    match &result {
        Ok(()) => conn.close(VarInt::from_u32(CLOSE_DONE), b"done"),
        Err(err) => conn.close(VarInt::from_u32(CLOSE_ERROR), format!("{err:#}").as_bytes()),
    }
    drop(guard);
    emit(
        &ctx.events,
        Event::Disconnected {
            fingerprint: peer_fp,
        },
    );

    let mut peers = ctx.peers.lock().expect("peers lock");
    if let Some(slot) = peers.get_mut(&peer_id) {
        if slot
            .current
            .as_ref()
            .is_some_and(|c| c.stable_id() == conn.stable_id())
        {
            slot.current = None;
        }
        // Forget the device once nothing of it is left, so the map does not
        // grow with every certificate a stranger makes up.
        if slot.current.is_none() && Arc::strong_count(&slot.lock) == 1 {
            peers.remove(&peer_id);
        }
    }
    result
}

async fn session(conn: &Connection, peer_fp: Fingerprint, ctx: &Ctx) -> Result<()> {
    let opening = async {
        let (mut send, mut recv) = conn.accept_bi().await?;
        let hs = handshake_as_receiver(
            conn,
            &mut send,
            &mut recv,
            &ctx.device(),
            &ctx.fingerprint,
            &peer_fp,
        )
        .await?;
        anyhow::Ok((send, recv, hs))
    };
    let (mut send, mut recv, hs) = tokio::time::timeout(HANDSHAKE_TIMEOUT, opening)
        .await
        .map_err(|_| anyhow::anyhow!("the sender took too long to introduce itself"))??;
    let (peer, code) = (hs.peer, hs.code);
    emit(
        &ctx.events,
        Event::Connected {
            peer: peer.clone(),
            fingerprint: peer_fp,
            direction: Direction::Receive,
            code,
        },
    );

    // Large offers from strangers share a memory budget; a trusted device
    // is never turned away because strangers filled it.
    let trusted = ctx.is_trusted(&peer_fp);
    let read = async {
        if trusted {
            read_control(&mut recv).await
        } else {
            read_control_budgeted(&mut recv, &ctx.offer_budget).await
        }
    };
    let offer = match tokio::time::timeout(OFFER_READ_TIMEOUT, read)
        .await
        .map_err(|_| anyhow::anyhow!("the sender took too long to send its offer"))??
    {
        Some(Control::Offer(offer)) => offer,
        Some(_) => bail!("expected an offer"),
        None => return Ok(()),
    };
    if let Err(err) = offer.validate() {
        let msg = Control::Error(ErrorMsg {
            code: ErrorCode::BadMessage,
            message: err.to_string(),
        });
        let _ = write_control(&mut send, &msg).await;
        bail!("rejected malformed offer: {err}");
    }
    let transfer_id = offer.transfer_id;

    let slot = if trusted {
        None
    } else {
        let Some(slot) = ctx.reserve_pending() else {
            tracing::info!(peer = %peer.name, "too many offers waiting, declining one");
            decline(conn, &mut send, transfer_id, DeclineReason::Busy).await;
            return Ok(());
        };
        Some(slot)
    };
    let (respond, decision) = oneshot::channel();
    emit(
        &ctx.events,
        Event::IncomingOffer {
            peer: peer.clone(),
            fingerprint: peer_fp,
            offer: summarize(transfer_id, &offer.payload),
            code,
            respond,
        },
    );
    // A sender that gives up while the user decides takes its question
    // with it, so it cannot hold a place in the queue.
    // An answer that is already there wins over the sender leaving.
    let accepted = tokio::select! {
        biased;
        answer = tokio::time::timeout(DECISION_TIMEOUT, decision) => matches!(answer, Ok(Ok(true))),
        _ = conn.closed() => {
            emit(&ctx.events, Event::OfferWithdrawn { transfer_id });
            return Ok(());
        }
    };
    drop(slot);
    if !accepted {
        decline(conn, &mut send, transfer_id, DeclineReason::UserDeclined).await;
        return Ok(());
    }

    match offer.payload {
        OfferPayload::Text { text } => {
            write_control(
                &mut send,
                &Control::Accept(Accept {
                    transfer_id,
                    files: Vec::new(),
                }),
            )
            .await?;
            emit(&ctx.events, Event::TextReceived { peer, text });
            write_control(&mut send, &Control::TransferDone(transfer_id)).await?;
            wait_for_close(conn).await;
            Ok(())
        }
        OfferPayload::Files {
            entries,
            total_bytes,
        } => {
            let result = receive_files(
                conn,
                send,
                recv,
                ctx,
                &peer,
                transfer_id,
                entries,
                total_bytes,
            )
            .await;
            emit(
                &ctx.events,
                Event::TransferFinished {
                    transfer_id,
                    direction: Direction::Receive,
                    result: result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")),
                },
            );
            result
        }
    }
}

/// What the user is asked about, with names as they will be saved.
fn summarize(transfer_id: TransferId, payload: &OfferPayload) -> OfferSummary {
    let content = match payload {
        OfferPayload::Text { text } => OfferContent::Text(text.clone()),
        OfferPayload::Files {
            entries,
            total_bytes,
        } => {
            let mut tops = BTreeSet::new();
            let mut nested = false;
            let mut files = 0;
            let mut sample = Vec::new();
            for e in entries {
                // The offer passed `validate`, so every path sanitizes.
                let Ok(parts) = sanitize_rel_path(&e.rel_path) else {
                    continue;
                };
                nested |= parts.len() > 1 || e.kind == EntryKind::Dir;
                if e.kind == EntryKind::File {
                    files += 1;
                }
                if sample.len() < SUMMARY_NAMES {
                    sample.push((parts.join("/"), e.size, e.kind == EntryKind::Dir));
                }
                tops.insert(parts.into_iter().next().unwrap_or_default());
            }
            OfferContent::Files {
                folder: tops.len() == 1 && nested,
                top_count: tops.len(),
                tops: tops.into_iter().take(SUMMARY_NAMES).collect(),
                files,
                total_bytes: *total_bytes,
                sample,
                entries: entries.len(),
            }
        }
    };
    OfferSummary {
        transfer_id,
        content,
    }
}

async fn decline(
    conn: &Connection,
    send: &mut quinn::SendStream,
    transfer_id: TransferId,
    reason: DeclineReason,
) {
    let _ = write_control(
        send,
        &Control::Decline(Decline {
            transfer_id,
            reason,
        }),
    )
    .await;
    let _ = send.finish();
    wait_for_close(conn).await;
    conn.close(VarInt::from_u32(CLOSE_DECLINED), b"declined");
}

/// Gives the sender a moment to read our last message and close first.
async fn wait_for_close(conn: &Connection) {
    let _ = tokio::time::timeout(Duration::from_secs(10), conn.closed()).await;
}

#[allow(clippy::too_many_arguments)]
async fn receive_files(
    conn: &Connection,
    mut send: quinn::SendStream,
    mut recv: RecvStream,
    ctx: &Ctx,
    peer: &DeviceInfo,
    transfer_id: TransferId,
    entries: Vec<OfferEntry>,
    total_bytes: u64,
) -> Result<()> {
    let save_dir = ctx.save_dir();
    let partial_dir = save_dir.join(PARTIAL_DIR);
    let peer_id = peer.id;

    // Look at what an earlier try left, then check the space before any
    // folder is made.
    let dir = save_dir.clone();
    let plan = spawn_blocking(move || plan_files(&dir, &peer_id, entries)).await??;
    let resumed_bytes = plan.resumed_bytes;
    let need = total_bytes.saturating_sub(resumed_bytes);
    let (space, others) = ctx.reserve_space(need);
    let dir = save_dir.clone();
    let free = spawn_blocking(move || fs4::available_space(&dir)).await?;
    if free.is_ok_and(|free| free < need.saturating_add(others).saturating_add(SPACE_MARGIN)) {
        drop(space);
        decline(conn, &mut send, transfer_id, DeclineReason::NoSpace).await;
        bail!("not enough free space in {}", save_dir.display());
    }
    let dir = save_dir.clone();
    let placed = spawn_blocking(move || place_files(&dir, &peer_id, plan)).await??;
    let top_records = placed.top_records;
    open_data_flow(conn);

    write_control(
        &mut send,
        &Control::Accept(Accept {
            transfer_id,
            files: placed.accept,
        }),
    )
    .await?;
    emit(
        &ctx.events,
        Event::TransferStarted {
            transfer_id,
            direction: Direction::Receive,
            peer: peer.clone(),
            total_bytes,
            resumed_bytes,
        },
    );

    // One task owns the control send stream; everyone else queues messages.
    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel::<Control>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = ctl_rx.recv().await {
            if write_control(&mut send, &msg).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });

    let pending = placed.files.len();
    let session = Arc::new(Session {
        transfer_id,
        files: placed.files.into_iter().map(|f| (f.file_id, f)).collect(),
        ctl: ctl_tx,
        events: ctx.events.clone(),
        space,
        bytes_done: AtomicU64::new(resumed_bytes),
        total_bytes,
        pending: AtomicUsize::new(pending),
        all_saved: Notify::new(),
    });
    ctx.active.lock().expect("active lock").insert(
        transfer_id,
        ActiveTransfer {
            conn: conn.clone(),
            ctl: session.ctl.clone(),
        },
    );
    if pending == 0 {
        session.send_ctl(Control::TransferDone(transfer_id));
        session.all_saved.notify_one();
    }

    // Control messages and new data streams arrive through channels so the
    // select below never drops a half-read frame.
    let (in_tx, mut ctl_in) = mpsc::unbounded_channel::<Result<Control>>();
    let reader = tokio::spawn(async move {
        loop {
            match read_control(&mut recv).await {
                Ok(Some(msg)) => {
                    if in_tx.send(Ok(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    let _ = in_tx.send(Err(err));
                    break;
                }
            }
        }
    });

    let mut data_tasks = JoinSet::new();
    let outcome: Result<()> = loop {
        tokio::select! {
            biased;
            _ = session.all_saved.notified() => break Ok(()),
            msg = ctl_in.recv() => match msg {
                Some(Ok(Control::FileDone(done))) => {
                    let file = match session.file(done.file_id) {
                        Ok(file) => file,
                        Err(err) => break Err(err),
                    };
                    file.set_expected_root(done.root);
                    if let Err(err) = session.clone().finalize(file).await {
                        break Err(err);
                    }
                }
                Some(Ok(Control::Cancel(_))) => break Err(anyhow::anyhow!("the sender cancelled")),
                Some(Ok(Control::Error(e))) => break Err(anyhow::anyhow!("sender error {:?}: {}", e.code, peer_text(&e.message))),
                Some(Ok(other)) => tracing::debug!("ignoring control message {}", kind(&other)),
                Some(Err(err)) => break Err(err.context("control stream failed")),
                None => break Err(anyhow::anyhow!("the sender closed the control stream")),
            },
            stream = conn.accept_uni() => match stream {
                Ok(stream) => {
                    let session = session.clone();
                    data_tasks.spawn(async move {
                        if let Err(err) = data_stream(stream, session).await {
                            tracing::debug!("data stream ended: {err:#}");
                        }
                    });
                }
                Err(err) => break Err(anyhow::Error::new(err).context("connection lost")),
            },
        }
    };

    // Drop our handle on the control queue too, or the writer never ends.
    ctx.active.lock().expect("active lock").remove(&transfer_id);

    if outcome.is_ok() {
        wait_for_close(conn).await;
        conn.close(VarInt::from_u32(CLOSE_DONE), b"done");
    } else {
        conn.close(VarInt::from_u32(CLOSE_ERROR), b"transfer failed");
    }
    // Let data tasks finish their current chunk so the journal is consistent
    // before the next connection from this peer reopens the files.
    while data_tasks.join_next().await.is_some() {}
    reader.abort();
    drop(session);
    let _ = writer.await;
    if outcome.is_ok() {
        for record in &top_records {
            let _ = fs::remove_file(record);
        }
        // Leave no empty hidden folder behind in the user's save folder. This
        // only removes it when empty, so other transfers' partial files stay.
        let _ = fs::remove_dir(&partial_dir);
    }
    outcome
}

/// State shared by one transfer's tasks.
struct Session {
    transfer_id: TransferId,
    files: HashMap<u32, Arc<PartialFile>>,
    ctl: mpsc::UnboundedSender<Control>,
    events: EventTx,
    /// Free space still set aside for this transfer.
    space: Reservation,
    bytes_done: AtomicU64,
    total_bytes: u64,
    /// Files not yet saved.
    pending: AtomicUsize,
    all_saved: Notify,
}

impl Session {
    fn file(&self, file_id: u32) -> Result<Arc<PartialFile>> {
        self.files
            .get(&file_id)
            .cloned()
            .with_context(|| format!("unknown file_id {file_id}"))
    }

    fn send_ctl(&self, msg: Control) {
        let _ = self.ctl.send(msg);
    }

    fn progress(&self, delta: i64) {
        let done = if delta >= 0 {
            self.bytes_done.fetch_add(delta as u64, Ordering::Relaxed) + delta as u64
        } else {
            let d = delta.unsigned_abs();
            self.bytes_done
                .fetch_sub(d, Ordering::Relaxed)
                .saturating_sub(d)
        };
        emit(
            &self.events,
            Event::Progress {
                transfer_id: self.transfer_id,
                direction: Direction::Receive,
                bytes_done: done,
                total_bytes: self.total_bytes,
            },
        );
    }

    /// Saves `file` if it is complete and its root hash is known.
    async fn finalize(self: Arc<Self>, file: Arc<PartialFile>) -> Result<()> {
        let f = file.clone();
        let outcome = spawn_blocking(move || f.try_finalize()).await??;
        match outcome {
            Finalize::NotReady | Finalize::AlreadyDone => {}
            Finalize::Saved(path) => {
                tracing::info!(path = %path.display(), "saved");
                emit(
                    &self.events,
                    Event::FileSaved {
                        transfer_id: self.transfer_id,
                        path,
                    },
                );
                self.send_ctl(Control::FileResult(FileResult {
                    transfer_id: self.transfer_id,
                    file_id: file.file_id,
                    ok: true,
                }));
                if self.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                    self.send_ctl(Control::TransferDone(self.transfer_id));
                    self.all_saved.notify_one();
                }
            }
            Finalize::Mismatch => {
                tracing::warn!(
                    file_id = file.file_id,
                    "root hash mismatch, asking for the file again"
                );
                self.progress(-(file.size as i64));
                self.send_ctl(Control::FileResult(FileResult {
                    transfer_id: self.transfer_id,
                    file_id: file.file_id,
                    ok: false,
                }));
            }
        }
        Ok(())
    }
}

async fn data_stream(mut recv: RecvStream, session: Arc<Session>) -> Result<()> {
    let mut kind = [0u8; 1];
    recv.read_exact(&mut kind).await?;
    ensure!(
        kind[0] == STREAM_KIND_DATA,
        "unknown stream kind {}",
        kind[0]
    );

    let mut buf = Vec::new();
    while let Some(header) = read_frame::<ChunkHeader>(&mut recv, MAX_CHUNK_HEADER_FRAME).await? {
        ensure!(
            header.transfer_id == session.transfer_id,
            "chunk for another transfer"
        );
        let file = session.file(header.file_id)?;
        let expected = chunk_len(file.size, file.chunk_size, header.index)
            .context("chunk index past end of file")?;
        ensure!(
            header.len == expected,
            "chunk {} has wrong length",
            header.index
        );

        buf.resize(header.len as usize, 0);
        recv.read_exact(&mut buf).await?;

        let data = std::mem::take(&mut buf);
        let f = file.clone();
        let (index, want) = (header.index, header.hash);
        let (data, stored) = spawn_blocking(move || {
            if chunk_hash(&data) != want {
                return (data, Ok(None));
            }
            let stored = f.write_chunk(index, &data, want).map(Some);
            (data, stored)
        })
        .await?;
        buf = data;

        match stored? {
            None => {
                tracing::warn!(file_id = file.file_id, index, "chunk failed its hash check");
                session.send_ctl(Control::ChunkNack(ChunkNack {
                    transfer_id: session.transfer_id,
                    file_id: file.file_id,
                    index,
                }));
            }
            Some(true) => {
                session.space.consume(u64::from(header.len));
                session.progress(i64::from(header.len));
                if file.is_complete() {
                    session.clone().finalize(file).await?;
                }
            }
            Some(false) => {} // duplicate
        }
    }
    Ok(())
}

/// What an offer will become on disk, before any folder is made.
struct Plan {
    /// Files with their path inside the save folder, top folder not yet
    /// chosen.
    files: Vec<(PartialFile, Vec<String>)>,
    /// Folder entries, the same way.
    dirs: Vec<Vec<String>>,
    /// Top-level folders: lowercased name → (name, fingerprint of the part
    /// of the offer inside it).
    tops: HashMap<String, (String, [u8; 32])>,
    resumed_bytes: u64,
}

/// Sanitizes every path, gives entries that would land on the same name
/// (`A.txt` and `a.txt` on a disk that ignores case) numbered names, and
/// opens each file's partial download from an earlier try. Creates nothing
/// outside the partial folder.
fn plan_files(save_dir: &Path, peer: &DeviceId, entries: Vec<OfferEntry>) -> Result<Plan> {
    let partial_dir = save_dir.join(PARTIAL_DIR);
    fs::create_dir_all(&partial_dir)
        .with_context(|| format!("creating {}", partial_dir.display()))?;

    let mut parsed = Vec::with_capacity(entries.len());
    // Every folder path, lowercased, so a file never takes a folder's name.
    let mut folders = HashSet::new();
    for entry in entries {
        let parts = sanitize_rel_path(&entry.rel_path)?;
        let last = if entry.kind == EntryKind::Dir {
            parts.len()
        } else {
            parts.len() - 1
        };
        for n in 1..=last {
            folders.insert(parts[..n].join("/").to_lowercase());
        }
        parsed.push((entry, parts));
    }

    let mut used = HashSet::new();
    // Paths sent twice (older senders did this for two same-named files)
    // need resume keys of their own, or they would share one partial file.
    let mut sent_paths = HashSet::new();
    let mut tops: HashMap<String, (String, blake3::Hasher)> = HashMap::new();
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut resumed_bytes = 0;
    for (entry, mut parts) in parsed {
        if entry.kind == EntryKind::File {
            let name = parts.pop().expect("a path has a last part");
            let mut n = 0;
            loop {
                let candidate = if n == 0 {
                    name.clone()
                } else {
                    numbered_name(&name, n)
                };
                parts.push(candidate);
                let key = parts.join("/").to_lowercase();
                if !folders.contains(&key) && used.insert(key) {
                    break;
                }
                parts.pop();
                n += 1;
            }
        }
        if parts.len() > 1 || entry.kind == EntryKind::Dir {
            let (_, hasher) = tops.entry(parts[0].to_lowercase()).or_insert_with(|| {
                let mut h = blake3::Hasher::new();
                h.update(b"onedrop/top-content/v1");
                (parts[0].clone(), h)
            });
            hasher.update(&[entry.kind as u8]);
            hasher.update(parts.join("/").to_lowercase().as_bytes());
            hasher.update(&[0]);
            hasher.update(&entry.size.to_le_bytes());
            hasher.update(&entry.chunk_size.to_le_bytes());
            hasher.update(&entry.modified_unix_ms.unwrap_or(i64::MIN).to_le_bytes());
        }
        match entry.kind {
            EntryKind::Dir => dirs.push(parts),
            EntryKind::File => {
                let key_path = if sent_paths.insert(entry.rel_path.clone()) {
                    entry.rel_path.clone()
                } else {
                    format!("{}\0{}", entry.rel_path, entry.file_id)
                };
                let file = PartialFile::open(&partial_dir, save_dir, peer, &entry, &key_path)?;
                resumed_bytes += file.stored_bytes();
                files.push((file, parts));
            }
        }
    }
    let tops = tops
        .into_iter()
        .map(|(key, (name, h))| (key, (name, *h.finalize().as_bytes())))
        .collect();
    Ok(Plan {
        files,
        dirs,
        tops,
        resumed_bytes,
    })
}

struct Placed {
    files: Vec<Arc<PartialFile>>,
    accept: Vec<AcceptFile>,
    /// Notes of which folder each top-level folder went to; deleted once
    /// the transfer is complete.
    top_records: Vec<PathBuf>,
}

/// Chooses a new folder for each top-level folder, makes the folders and
/// gives every file its final path.
fn place_files(save_dir: &Path, peer: &DeviceId, plan: Plan) -> Result<Placed> {
    let partial_dir = save_dir.join(PARTIAL_DIR);
    // What each top-level folder may hold, lowercased and relative to it:
    // its files and folders and the folders between.
    let mut inside: HashMap<String, HashSet<String>> = HashMap::new();
    let paths = plan
        .dirs
        .iter()
        .chain(plan.files.iter().map(|(_, parts)| parts));
    for parts in paths.filter(|parts| parts.len() > 1) {
        let known = inside.entry(parts[0].to_lowercase()).or_default();
        for n in 2..=parts.len() {
            known.insert(parts[1..n].join("/").to_lowercase());
        }
    }
    let mut chosen = HashMap::new();
    let mut top_records = Vec::new();
    for (key, (name, content)) in plan.tops {
        let known = inside.remove(&key).unwrap_or_default();
        let (folder, record) = choose_top(save_dir, &partial_dir, peer, &name, &content, &known)?;
        top_records.push(record);
        chosen.insert(key, folder);
    }
    // Files at the top level keep their name; everything in a folder
    // moves into the folder chosen for it.
    let resolve = |mut parts: Vec<String>, is_dir: bool| {
        if (parts.len() > 1 || is_dir)
            && let Some(folder) = chosen.get(&parts[0].to_lowercase())
        {
            parts[0] = folder.clone();
        }
        let mut path = save_dir.to_path_buf();
        path.extend(parts);
        path
    };

    for parts in plan.dirs {
        let path = resolve(parts, true);
        make_dirs(save_dir, &path).with_context(|| format!("creating {}", path.display()))?;
    }

    let mut files = Vec::with_capacity(plan.files.len());
    let mut accept = Vec::with_capacity(plan.files.len());
    for (mut file, parts) in plan.files {
        file.target = resolve(parts, false);
        accept.push(AcceptFile {
            file_id: file.file_id,
            have: file.have_ranges(),
        });
        files.push(Arc::new(file));
    }
    Ok(Placed {
        files,
        accept,
        top_records,
    })
}

/// `name (n).ext`, cut so it stays a valid file name.
fn numbered_name(name: &str, n: u32) -> String {
    crate::fsio::numbered(Path::new(name), n)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{name} ({n})"))
}

/// Picks the folder a top-level folder of an offer is saved in: always a
/// new one (`Photos`, else `Photos (1)`, ...), so a sender can never add
/// files to a folder that was already there. If an interrupted try of the
/// same offer made one, and that very folder is still there (same disk
/// identity, not just the same name) and holds nothing but what this offer
/// puts there, it is filled up instead. Returns the folder name and the note
/// that remembers it.
fn choose_top(
    save_dir: &Path,
    partial_dir: &Path,
    peer: &DeviceId,
    name: &str,
    content: &[u8; 32],
    known: &HashSet<String>,
) -> Result<(String, PathBuf)> {
    let key = blake3::Hasher::new()
        .update(b"onedrop/top/v2")
        .update(peer.to_hex().as_bytes())
        .update(content)
        .finalize();
    let record = partial_dir.join(format!("{}.top", &key.to_hex()[..32]));
    if let Ok(prev) = fs::read_to_string(&record) {
        let mut lines = prev.lines();
        if let (Some(folder), Some(id)) = (lines.next(), lines.next()) {
            let same = !id.is_empty()
                && sanitize_component(folder).is_ok_and(|c| c == folder)
                && save_dir
                    .join(folder)
                    .symlink_metadata()
                    .ok()
                    .filter(|m| m.is_dir())
                    .and_then(|m| dir_identity(&m))
                    .is_some_and(|now| now == id)
                // Disks reuse the identity of a deleted folder, so a folder
                // the user made again could pass for the old one; theirs
                // would hold something this offer does not.
                && holds_only(&save_dir.join(folder), known);
            if same {
                // Written again so the clean-up of old partial files sees
                // that it is still in use.
                let _ = fs::write(&record, &prev);
                return Ok((folder.to_owned(), record));
            }
        }
    }
    // The partial-download folder's name is taken.
    let wanted = if name.eq_ignore_ascii_case(PARTIAL_DIR) {
        &name[1..]
    } else {
        name
    };
    let chosen = create_unique_dir(save_dir, wanted)
        .with_context(|| format!("creating a folder for {wanted}"))?;
    let path = save_dir.join(&chosen);
    mark_downloaded(&path);
    let id = path
        .symlink_metadata()
        .ok()
        .and_then(|m| dir_identity(&m))
        .unwrap_or_default();
    fs::write(&record, format!("{chosen}\n{id}\n"))
        .with_context(|| format!("writing {}", record.display()))?;
    Ok((chosen, record))
}

/// Whether everything in `dir` is one of `known` (relative, lowercased
/// paths), apart from files the system adds by itself.
fn holds_only(dir: &Path, known: &HashSet<String>) -> bool {
    const SYSTEM: [&str; 3] = [".ds_store", "thumbs.db", "desktop.ini"];
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    let mut seen = 0usize;
    while let Some((path, rel)) = stack.pop() {
        let Ok(read) = fs::read_dir(&path) else {
            return false;
        };
        for entry in read {
            let Ok(entry) = entry else {
                return false;
            };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if SYSTEM.contains(&name.as_str()) {
                continue;
            }
            seen += 1;
            let sub = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if seen > known.len() || !known.contains(&sub) {
                return false;
            }
            match entry.file_type() {
                Ok(t) if t.is_dir() => stack.push((entry.path(), sub)),
                Ok(t) if t.is_file() => {}
                _ => return false,
            }
        }
    }
    true
}

/// Deletes partial downloads in `save_dir` that nobody resumed within
/// `max_age`, then the partial folder itself if that left it empty.
pub fn clean_stale_partials(save_dir: &Path, max_age: Duration) {
    let dir = save_dir.join(PARTIAL_DIR);
    let Ok(read) = fs::read_dir(&dir) else {
        return;
    };
    for entry in read.flatten() {
        let stale = entry.metadata().is_ok_and(|m| {
            m.is_file()
                && m.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > max_age)
        });
        if stale {
            let _ = fs::remove_file(entry.path());
        }
    }
    let _ = fs::remove_dir(&dir);
}

enum Finalize {
    NotReady,
    AlreadyDone,
    Saved(PathBuf),
    Mismatch,
}

enum DataHandle {
    NotOpen,
    Open(Arc<File>),
    Closed,
}

/// One file being received.
struct PartialFile {
    file_id: u32,
    size: u64,
    chunk_size: u32,
    modified: Option<SystemTime>,
    /// The save folder; folders are only made inside it.
    base: PathBuf,
    /// Where the file goes when it is complete. Set once its top-level
    /// folder is chosen.
    target: PathBuf,
    data_path: PathBuf,
    journal_path: PathBuf,
    header: journal::Header,
    data: Mutex<DataHandle>,
    state: Mutex<PartialState>,
}

struct PartialState {
    bitmap: ChunkBitmap,
    hashes: Vec<[u8; 32]>,
    journal: Option<File>,
    expected_root: Option<[u8; 32]>,
    finalized: bool,
}

impl PartialFile {
    /// Sets up a file, resuming from an earlier partial download if its
    /// journal matches and its chunks still verify.
    fn open(
        partial_dir: &Path,
        base: &Path,
        peer: &DeviceId,
        entry: &OfferEntry,
        key_path: &str,
    ) -> Result<Self> {
        let key = resume_key(
            peer,
            key_path,
            entry.size,
            entry.modified_unix_ms,
            entry.chunk_size,
        );
        let name = hex(&key);
        let data_path = partial_dir.join(format!("{name}.part"));
        let journal_path = partial_dir.join(format!("{name}.journal"));
        let header = journal::Header {
            key,
            size: entry.size,
            chunk_size: entry.chunk_size,
        };
        let count = chunk_count(entry.size, entry.chunk_size);

        let resumed = journal::load(&journal_path, &header, count)?
            .map(|(bitmap, hashes)| {
                verify_existing(&data_path, entry.size, entry.chunk_size, bitmap, hashes)
            })
            .transpose()?
            .flatten();
        let (bitmap, hashes) = match resumed {
            Some((bitmap, hashes)) => {
                let records = (0..count)
                    .filter(|&i| bitmap.get(i))
                    .map(|i| (i, &hashes[i as usize]));
                journal::rewrite(&journal_path, &header, records)?;
                tracing::info!(file = %entry.rel_path, chunks = bitmap.done(), "resuming");
                (bitmap, hashes)
            }
            None => {
                let _ = fs::remove_file(&journal_path);
                let _ = fs::remove_file(&data_path);
                (ChunkBitmap::new(count), vec![[0u8; 32]; count as usize])
            }
        };

        let modified = entry
            .modified_unix_ms
            .and_then(|ms| u64::try_from(ms).ok())
            .map(|ms| UNIX_EPOCH + Duration::from_millis(ms));
        Ok(Self {
            file_id: entry.file_id,
            size: entry.size,
            chunk_size: entry.chunk_size,
            modified,
            base: base.to_path_buf(),
            target: PathBuf::new(),
            data_path,
            journal_path,
            header,
            data: Mutex::new(DataHandle::NotOpen),
            state: Mutex::new(PartialState {
                bitmap,
                hashes,
                journal: None,
                expected_root: None,
                finalized: false,
            }),
        })
    }

    fn have_ranges(&self) -> Vec<ChunkRange> {
        self.state.lock().expect("state lock").bitmap.to_ranges()
    }

    fn stored_bytes(&self) -> u64 {
        let state = self.state.lock().expect("state lock");
        (0..state.bitmap.len())
            .filter(|&i| state.bitmap.get(i))
            .filter_map(|i| chunk_len(self.size, self.chunk_size, i))
            .map(u64::from)
            .sum()
    }

    fn is_complete(&self) -> bool {
        self.state.lock().expect("state lock").bitmap.is_complete()
    }

    fn set_expected_root(&self, root: [u8; 32]) {
        self.state.lock().expect("state lock").expected_root = Some(root);
    }

    fn data_file(&self) -> io::Result<Arc<File>> {
        let mut handle = self.data.lock().expect("data lock");
        match &*handle {
            DataHandle::Open(file) => Ok(file.clone()),
            DataHandle::Closed => Err(io::Error::other("file is already saved")),
            DataHandle::NotOpen => {
                // Not sized up front: a sender that is accepted and then
                // vanishes should not leave a huge empty file behind.
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&self.data_path)?;
                let file = Arc::new(file);
                *handle = DataHandle::Open(file.clone());
                Ok(file)
            }
        }
    }

    /// Writes a verified chunk and records it. `false` if it was already
    /// stored.
    fn write_chunk(&self, index: u64, data: &[u8], hash: [u8; 32]) -> io::Result<bool> {
        {
            let state = self.state.lock().expect("state lock");
            if state.finalized || state.bitmap.get(index) {
                return Ok(false);
            }
        }
        let file = self.data_file()?;
        write_all_at(&file, data, chunk_offset(index, self.chunk_size))?;

        let mut state = self.state.lock().expect("state lock");
        if state.finalized || state.bitmap.get(index) {
            return Ok(false);
        }
        if state.journal.is_none() {
            state.journal = Some(journal::open_append(&self.journal_path, &self.header)?);
        }
        journal::append(state.journal.as_mut().expect("journal open"), index, &hash)?;
        state.hashes[index as usize] = hash;
        state.bitmap.set(index);
        Ok(true)
    }

    fn try_finalize(&self) -> io::Result<Finalize> {
        let mut state = self.state.lock().expect("state lock");
        if state.finalized {
            return Ok(Finalize::AlreadyDone);
        }
        let Some(expected) = state.expected_root else {
            return Ok(Finalize::NotReady);
        };
        if !state.bitmap.is_complete() {
            return Ok(Finalize::NotReady);
        }
        if root_hash(state.hashes.iter()) != expected {
            let count = state.bitmap.len();
            state.bitmap = ChunkBitmap::new(count);
            state.hashes.fill([0u8; 32]);
            state.expected_root = None;
            state.journal = None;
            let _ = fs::remove_file(&self.journal_path);
            return Ok(Finalize::Mismatch);
        }

        let open = match std::mem::replace(
            &mut *self.data.lock().expect("data lock"),
            DataHandle::Closed,
        ) {
            DataHandle::Open(file) => Some(file),
            DataHandle::NotOpen | DataHandle::Closed => None,
        };
        let file = match open {
            Some(file) => file,
            // Empty file, or every chunk came from an earlier try.
            None => Arc::new(
                OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&self.data_path)?,
            ),
        };
        if file.metadata()?.len() != self.size {
            file.set_len(self.size)?;
        }
        file.sync_all()?;
        if let Some(modified) = self.modified {
            let _ = file.set_modified(modified);
        }
        drop(file);
        state.journal = None;

        if let Some(parent) = self.target.parent() {
            make_dirs(&self.base, parent)?;
        }
        mark_downloaded(&self.data_path);
        let final_path = rename_unique(&self.data_path, &self.target)?;
        let _ = fs::remove_file(&self.journal_path);
        state.finalized = true;
        Ok(Finalize::Saved(final_path))
    }
}

/// Re-reads every chunk the journal claims and keeps those whose hash still
/// matches. `None` if nothing usable is left.
fn verify_existing(
    data_path: &Path,
    size: u64,
    chunk_size: u32,
    mut bitmap: ChunkBitmap,
    hashes: Vec<[u8; 32]>,
) -> io::Result<Option<(ChunkBitmap, Vec<[u8; 32]>)>> {
    let file = match File::open(data_path) {
        Ok(f) if f.metadata()?.len() <= size => f,
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut buf = Vec::new();
    for index in 0..bitmap.len() {
        if !bitmap.get(index) {
            continue;
        }
        let len = chunk_len(size, chunk_size, index).expect("index below chunk count") as usize;
        buf.resize(len, 0);
        let ok = read_exact_at(&file, &mut buf, chunk_offset(index, chunk_size)).is_ok()
            && chunk_hash(&buf) == hashes[index as usize];
        if !ok {
            bitmap.clear(index);
        }
    }
    Ok((bitmap.done() > 0).then_some((bitmap, hashes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(file_id: u32, rel_path: &str, kind: EntryKind) -> OfferEntry {
        OfferEntry {
            file_id,
            rel_path: rel_path.into(),
            kind,
            size: 0,
            modified_unix_ms: None,
            mime: None,
            chunk_size: onedrop_proto::DEFAULT_CHUNK_SIZE,
        }
    }

    #[test]
    fn names_that_collide_get_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let peer = crate::Identity::generate()
            .unwrap()
            .fingerprint()
            .device_id();
        let entries = vec![
            entry(1, "Notes.txt", EntryKind::File),
            entry(2, "notes.txt", EntryKind::File),
            entry(3, "NOTES.TXT", EntryKind::File),
            entry(4, "a/x", EntryKind::File),
            entry(5, "A", EntryKind::Dir),
            entry(6, "a", EntryKind::File),
            entry(7, "a?", EntryKind::File),
            entry(8, "a_", EntryKind::File),
        ];
        let plan = plan_files(dir.path(), &peer, entries).unwrap();
        let names: Vec<String> = plan.files.iter().map(|(_, p)| p.join("/")).collect();
        assert_eq!(
            names,
            [
                "Notes.txt",
                "notes (1).txt",
                "NOTES (2).TXT",
                "a/x",
                "a (1)",
                "a_",
                "a_ (1)"
            ]
        );
        assert_eq!(plan.tops.len(), 1, "a/ and A/ are one folder");
    }

    #[test]
    fn a_folder_that_holds_the_users_files_is_not_filled() {
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path();
        let partial = save.join(PARTIAL_DIR);
        fs::create_dir_all(&partial).unwrap();
        let peer = crate::Identity::generate()
            .unwrap()
            .fingerprint()
            .device_id();
        let content = [7u8; 32];
        let known: HashSet<String> = ["sub".to_owned(), "sub/a.txt".to_owned()].into();
        let choose = || {
            choose_top(save, &partial, &peer, "proj", &content, &known)
                .unwrap()
                .0
        };

        assert_eq!(choose(), "proj");
        // The same folder, holding only what the offer puts there, is
        // filled up again.
        fs::create_dir(save.join("proj/sub")).unwrap();
        fs::write(save.join("proj/sub/a.txt"), b"a").unwrap();
        fs::write(save.join("proj/.DS_Store"), b"").unwrap();
        assert_eq!(choose(), "proj");
        // Something of the user's in it, as when a folder they made again
        // got the old one's disk identity: a new folder instead.
        fs::write(save.join("proj/sub/mine.txt"), b"mine").unwrap();
        assert_eq!(choose(), "proj (1)");
    }

    #[test]
    fn a_path_sent_twice_gets_its_own_name_and_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let peer = crate::Identity::generate()
            .unwrap()
            .fingerprint()
            .device_id();
        let mut one = entry(1, "notes.txt", EntryKind::File);
        let mut two = entry(2, "notes.txt", EntryKind::File);
        one.size = 5;
        two.size = 5;
        let plan = plan_files(dir.path(), &peer, vec![one, two]).unwrap();
        let names: Vec<String> = plan.files.iter().map(|(_, p)| p.join("/")).collect();
        assert_eq!(names, ["notes.txt", "notes (1).txt"]);
        assert_ne!(
            plan.files[0].0.data_path, plan.files[1].0.data_path,
            "each file has its own partial download"
        );
    }
}
