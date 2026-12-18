//! Receiving: accept connections, ask the user, write chunks, verify, resume.
//!
//! Each accepted file is written to `<save dir>/.onedrop-partial/<key>.part`
//! with a sidecar journal. When every chunk is stored and the sender's root
//! hash matches, the file is fsynced and renamed to its final name, so a
//! half-written file never appears under its real name.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use onedrop_proto::chunk::{chunk_count, chunk_hash, chunk_len, chunk_offset, root_hash};
use onedrop_proto::path::sanitize_rel_path;
use onedrop_proto::resume::resume_key;
use onedrop_proto::{
    Accept, AcceptFile, Cancel, CancelReason, ChunkBitmap, ChunkHeader, ChunkNack, ChunkRange,
    Control, Decline,
    DeclineReason, DeviceId, DeviceInfo, EntryKind, ErrorCode, ErrorMsg, FileResult, Fingerprint,
    MAX_CHUNK_HEADER_FRAME, OfferEntry, OfferPayload, STREAM_KIND_DATA, TransferId,
};
use quinn::{Connection, Endpoint, RecvStream, VarInt};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::{JoinSet, spawn_blocking};

use crate::events::{Direction, Event, EventTx, emit};
use crate::fsio::{hex, read_exact_at, unique_path, write_all_at};
use crate::journal;
use crate::net::{
    CLOSE_DECLINED, CLOSE_DONE, CLOSE_ERROR, CLOSE_SUPERSEDED, exchange_hello, peer_fingerprint,
    read_control, read_frame, write_control,
};

/// Folder inside the save folder that holds partial downloads.
pub const PARTIAL_DIR: &str = ".onedrop-partial";

/// How long to wait for the user to accept or decline.
const DECISION_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Extra free space to keep on the disk beyond what a transfer needs.
const SPACE_MARGIN: u64 = 64 << 20;

pub struct ReceiverConfig {
    pub save_dir: PathBuf,
    pub device: DeviceInfo,
}

/// Accepts incoming transfers on an endpoint.
pub struct Receiver {
    endpoint: Endpoint,
    ctx: Arc<Ctx>,
}

struct Ctx {
    save_dir: RwLock<PathBuf>,
    device: RwLock<DeviceInfo>,
    events: EventTx,
    /// One live connection per peer device; a new one replaces the old.
    peers: Mutex<HashMap<DeviceId, PeerSlot>>,
    /// Transfers that are moving data, so the user can stop one.
    active: Mutex<HashMap<TransferId, ActiveTransfer>>,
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
                events,
                peers: Mutex::new(HashMap::new()),
                active: Mutex::new(HashMap::new()),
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
            let ctx = self.ctx.clone();
            tokio::spawn(async move {
                // Failed transfers are already reported as events; dropped
                // links are routine on Wi-Fi, so this is not a warning.
                if let Err(err) = handle_incoming(incoming, ctx).await {
                    tracing::info!("incoming connection ended: {err:#}");
                }
            });
        }
    }
}

async fn handle_incoming(incoming: quinn::Incoming, ctx: Arc<Ctx>) -> Result<()> {
    let conn = incoming.await.context("handshake failed")?;
    let peer_fp = peer_fingerprint(&conn)?;
    let peer_id = peer_fp.device_id();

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
    let _guard = lock.lock_owned().await;

    let result = session(&conn, peer_fp, &ctx).await;
    match &result {
        Ok(()) => conn.close(VarInt::from_u32(CLOSE_DONE), b"done"),
        Err(err) => conn.close(VarInt::from_u32(CLOSE_ERROR), format!("{err:#}").as_bytes()),
    }

    let mut peers = ctx.peers.lock().expect("peers lock");
    if let Some(slot) = peers.get_mut(&peer_id)
        && slot
            .current
            .as_ref()
            .is_some_and(|c| c.stable_id() == conn.stable_id())
    {
        slot.current = None;
    }
    result
}

async fn session(conn: &Connection, peer_fp: Fingerprint, ctx: &Ctx) -> Result<()> {
    let (mut send, mut recv) = conn.accept_bi().await?;
    let peer = exchange_hello(&mut send, &mut recv, &ctx.device(), &peer_fp).await?;
    emit(
        &ctx.events,
        Event::Connected {
            peer: peer.clone(),
            fingerprint: peer_fp,
            direction: Direction::Receive,
        },
    );

    let offer = match read_control(&mut recv).await? {
        Some(Control::Offer(offer)) => offer,
        Some(other) => bail!("expected Offer, got {other:?}"),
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

    let (respond, decision) = oneshot::channel();
    emit(
        &ctx.events,
        Event::IncomingOffer {
            peer: peer.clone(),
            fingerprint: peer_fp,
            offer: offer.clone(),
            respond,
        },
    );
    let accepted = matches!(
        tokio::time::timeout(DECISION_TIMEOUT, decision).await,
        Ok(Ok(true))
    );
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
    let prepared =
        spawn_blocking(move || prepare_files(&save_dir, &peer_id, &entries, total_bytes)).await??;
    if prepared.no_space {
        decline(conn, &mut send, transfer_id, DeclineReason::NoSpace).await;
        bail!("not enough free space in {}", ctx.save_dir().display());
    }

    write_control(
        &mut send,
        &Control::Accept(Accept {
            transfer_id,
            files: prepared.accept,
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
            resumed_bytes: prepared.resumed_bytes,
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

    let pending = prepared.files.len();
    let session = Arc::new(Session {
        transfer_id,
        files: prepared.files.into_iter().map(|f| (f.file_id, f)).collect(),
        ctl: ctl_tx,
        events: ctx.events.clone(),
        bytes_done: AtomicU64::new(prepared.resumed_bytes),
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
                Some(Ok(Control::Error(e))) => break Err(anyhow::anyhow!("sender error {:?}: {}", e.code, e.message)),
                Some(Ok(other)) => tracing::debug!("ignoring control message {other:?}"),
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

struct Prepared {
    files: Vec<Arc<PartialFile>>,
    accept: Vec<AcceptFile>,
    resumed_bytes: u64,
    no_space: bool,
}

fn prepare_files(
    save_dir: &Path,
    peer: &DeviceId,
    entries: &[OfferEntry],
    total_bytes: u64,
) -> Result<Prepared> {
    let partial_dir = save_dir.join(PARTIAL_DIR);
    fs::create_dir_all(&partial_dir)
        .with_context(|| format!("creating {}", partial_dir.display()))?;

    let mut files = Vec::new();
    let mut accept = Vec::new();
    let mut resumed_bytes = 0;
    for entry in entries {
        let mut target = save_dir.to_path_buf();
        target.extend(sanitize_rel_path(&entry.rel_path)?);
        match entry.kind {
            EntryKind::Dir => {
                fs::create_dir_all(&target)
                    .with_context(|| format!("creating {}", target.display()))?;
            }
            EntryKind::File => {
                let file = PartialFile::open(&partial_dir, target, peer, entry)?;
                resumed_bytes += file.stored_bytes();
                accept.push(AcceptFile {
                    file_id: entry.file_id,
                    have: file.have_ranges(),
                });
                files.push(Arc::new(file));
            }
        }
    }

    let needed = total_bytes.saturating_sub(resumed_bytes) + SPACE_MARGIN;
    let no_space = fs4::available_space(save_dir).is_ok_and(|free| free < needed);
    Ok(Prepared {
        files,
        accept,
        resumed_bytes,
        no_space,
    })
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
        target: PathBuf,
        peer: &DeviceId,
        entry: &OfferEntry,
    ) -> Result<Self> {
        let key = resume_key(
            peer,
            &entry.rel_path,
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
            target,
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
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&self.data_path)?;
                if file.metadata()?.len() != self.size {
                    file.set_len(self.size)?;
                }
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
            fs::create_dir_all(parent)?;
        }
        let final_path = unique_path(&self.target);
        fs::rename(&self.data_path, &final_path)?;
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
        Ok(f) if f.metadata()?.len() == size => f,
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
