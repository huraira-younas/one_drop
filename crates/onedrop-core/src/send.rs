//! Sending: build the manifest, offer it, then stream the chunks the receiver
//! is missing over several parallel QUIC streams.
//!
//! Chunks the receiver already has (resume) are still read and hashed
//! locally, because the file's root hash covers every chunk. That re-read is
//! disk-speed, and it also catches a source file that changed in between.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use onedrop_proto::chunk::{
    chunk_count, chunk_hash, chunk_len, chunk_offset, is_valid_chunk_size, root_hash,
};
use onedrop_proto::frame::encode_frame;
use onedrop_proto::{
    Accept, ChunkBitmap, ChunkHeader, Control, DEFAULT_CHUNK_SIZE, DeclineReason, DeviceInfo,
    EntryKind, FileDone, Fingerprint, MAX_CHUNK_HEADER_FRAME, MAX_CHUNK_SIZE, MAX_CHUNKS_PER_OFFER,
    MAX_OFFER_ENTRIES, Offer, OfferEntry, OfferPayload, STREAM_KIND_DATA, TransferId,
};
use quinn::{Connection, Endpoint, RecvStream, SendStream, VarInt};
use ring::rand::{SecureRandom, SystemRandom};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::spawn_blocking;

use crate::events::{Direction, Event, EventTx, emit};
use crate::fsio::read_exact_at;
use crate::identity::Identity;
use crate::net::{
    CLOSE_DONE, CLOSE_ERROR, connect, handshake_as_sender, kind, peer_text, read_control,
    write_control,
};

/// How long to wait for the receiver to accept (a person is deciding).
const OFFER_TIMEOUT: Duration = Duration::from_secs(10 * 60 + 30);

/// How often one file may fail its final verification before giving up.
const MAX_FILE_RETRIES: u32 = 3;

/// How long the receiver has to finish `Hello` and pairing.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the user has to compare the verification code before sending.
/// The receiver waits a little longer for the offer.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(120);

/// OS clutter that is never sent from inside a folder.
const SKIPPED_NAMES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

/// The receiver said no. `send` returns this inside its error, so callers
/// can tell a refusal from a failure with `err.downcast_ref::<Declined>()`.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{peer} declined ({reason:?})")]
pub struct Declined {
    pub peer: String,
    pub reason: DeclineReason,
}

/// What to send.
#[derive(Debug, Clone)]
pub enum Payload {
    Text(String),
    /// Files and folders; folders are sent with everything inside.
    Paths(Vec<PathBuf>),
    /// Files that are already open, with the names to send them under,
    /// such as those a phone's file picker hands over without a path.
    Open(Vec<OpenFile>),
}

/// An open file and the name it is sent under.
#[derive(Debug, Clone)]
pub struct OpenFile {
    pub file: Arc<File>,
    pub name: String,
}

/// Where a file's bytes come from.
#[derive(Debug, Clone)]
enum Source {
    Path(PathBuf),
    Open(Arc<File>, String),
}

impl Source {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        match self {
            Source::Path(path) => read_exact_at(&File::open(path)?, buf, offset),
            Source::Open(file, _) => read_exact_at(file, buf, offset),
        }
    }

    fn label(&self) -> String {
        match self {
            Source::Path(path) => path.display().to_string(),
            Source::Open(_, name) => name.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SendOptions {
    /// Parallel data streams.
    pub streams: usize,
    /// Chunk size for every file; see `onedrop_proto::chunk::is_valid_chunk_size`.
    pub chunk_size: u32,
    /// Testing aid: drop the connection after sending this many chunks, to
    /// exercise resume.
    pub abort_after_chunks: Option<u64>,
    /// Ask the user to compare the verification code before anything about
    /// the transfer leaves this device (see [`Event::ConfirmCode`]). For
    /// receivers whose certificate the user has not checked before.
    pub confirm: bool,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self {
            streams: 4,
            chunk_size: DEFAULT_CHUNK_SIZE,
            abort_after_chunks: None,
            confirm: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SendOutcome {
    pub transfer_id: TransferId,
    pub peer: DeviceInfo,
    /// Size of every accepted file.
    pub total_bytes: u64,
    /// Bytes the receiver already had and were not sent again.
    pub resumed_bytes: u64,
}

/// Connects to `addr`, offers `payload` and sends it.
///
/// `expected` pins the receiver's certificate fingerprint (from discovery or
/// a QR code). `endpoint` should be a client endpoint used only for this
/// transfer: at the end this waits briefly for it to go idle so the final
/// close reaches the receiver.
#[allow(clippy::too_many_arguments)]
pub async fn send(
    identity: &Identity,
    me: &DeviceInfo,
    endpoint: &Endpoint,
    addr: SocketAddr,
    expected: Option<Fingerprint>,
    payload: Payload,
    opts: &SendOptions,
    events: &EventTx,
) -> Result<SendOutcome> {
    ensure!(opts.streams > 0, "need at least one stream");
    ensure!(
        is_valid_chunk_size(opts.chunk_size),
        "invalid chunk size {}",
        opts.chunk_size
    );

    let transfer_id = random_transfer_id()?;
    let (offer_payload, sources) = match payload {
        Payload::Text(text) => (OfferPayload::Text { text }, HashMap::new()),
        Payload::Paths(paths) => {
            let chunk_size = opts.chunk_size;
            spawn_blocking(move || build_manifest(&paths, chunk_size)).await??
        }
        Payload::Open(files) => {
            let chunk_size = opts.chunk_size;
            spawn_blocking(move || build_open_manifest(&files, chunk_size)).await??
        }
    };
    let offer = Offer {
        transfer_id,
        payload: offer_payload,
    };
    offer.validate().context("cannot send these items")?;

    let (conn, peer_fp) = connect(endpoint, identity, addr, expected).await?;
    let my_fp = identity.fingerprint();
    let result = run(&conn, &my_fp, peer_fp, me, offer, sources, opts, events).await;
    match &result {
        Ok(_) => conn.close(VarInt::from_u32(CLOSE_DONE), b"done"),
        Err(err) => conn.close(VarInt::from_u32(CLOSE_ERROR), format!("{err:#}").as_bytes()),
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), endpoint.wait_idle()).await;
    emit(
        events,
        Event::TransferFinished {
            transfer_id,
            direction: Direction::Send,
            result: result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")),
        },
    );
    result
}

#[allow(clippy::too_many_arguments)]
async fn run(
    conn: &Connection,
    my_fp: &Fingerprint,
    peer_fp: Fingerprint,
    me: &DeviceInfo,
    offer: Offer,
    sources: HashMap<u32, Source>,
    opts: &SendOptions,
    events: &EventTx,
) -> Result<SendOutcome> {
    let opening = async {
        let (mut send, mut recv) = conn.open_bi().await?;
        let hs = handshake_as_sender(conn, &mut send, &mut recv, me, my_fp, &peer_fp).await?;
        anyhow::Ok((send, recv, hs))
    };
    let (mut send, mut recv, hs) = tokio::time::timeout(HANDSHAKE_TIMEOUT, opening)
        .await
        .map_err(|_| anyhow!("the other device did not answer in time"))??;
    let peer = hs.peer;
    emit(
        events,
        Event::Connected {
            peer: peer.clone(),
            fingerprint: peer_fp,
            direction: Direction::Send,
            code: hs.code,
        },
    );

    if opts.confirm {
        let (respond, answer) = oneshot::channel();
        emit(
            events,
            Event::ConfirmCode {
                peer: peer.clone(),
                fingerprint: peer_fp,
                code: hs.code,
                respond,
            },
        );
        // Stop waiting at once if the receiver goes away meanwhile.
        tokio::select! {
            biased;
            answer = tokio::time::timeout(CONFIRM_TIMEOUT, answer) => match answer {
                Ok(Ok(true)) => {}
                Ok(Ok(false) | Err(_)) => bail!("stopped before sending"),
                Err(_) => bail!("the code was not confirmed in time"),
            },
            _ = conn.closed() => bail!("{} went away before the code was checked", peer.name),
        }
    }

    let transfer_id = offer.transfer_id;
    let entries = match &offer.payload {
        OfferPayload::Files { entries, .. } => Some(entries.clone()),
        OfferPayload::Text { .. } => None,
    };
    write_control(&mut send, &Control::Offer(offer)).await?;

    let reply = tokio::time::timeout(OFFER_TIMEOUT, read_control(&mut recv))
        .await
        .map_err(|_| anyhow!("{} did not answer", peer.name))??;
    let accept = match reply {
        Some(Control::Accept(accept)) => accept,
        Some(Control::Decline(d)) => {
            return Err(Declined {
                peer: peer.name.clone(),
                reason: d.reason,
            }
            .into());
        }
        Some(Control::Error(e)) => bail!(
            "{} refused: {:?}: {}",
            peer.name,
            e.code,
            peer_text(&e.message)
        ),
        Some(other) => bail!("expected Accept or Decline, got {}", kind(&other)),
        None => bail!("{} closed the connection", peer.name),
    };
    ensure!(
        accept.transfer_id == transfer_id,
        "answer is for another transfer"
    );

    let Some(entries) = entries else {
        wait_transfer_done(&mut recv).await?;
        return Ok(SendOutcome {
            transfer_id,
            peer,
            total_bytes: 0,
            resumed_bytes: 0,
        });
    };
    send_files(
        conn,
        send,
        recv,
        peer,
        transfer_id,
        &entries,
        &sources,
        accept,
        opts,
        events,
    )
    .await
}

async fn wait_transfer_done(recv: &mut RecvStream) -> Result<()> {
    loop {
        match read_control(recv).await? {
            Some(Control::TransferDone(_)) => return Ok(()),
            Some(Control::Error(e)) => {
                bail!("receiver error {:?}: {}", e.code, peer_text(&e.message))
            }
            Some(_) => {}
            None => bail!("receiver closed the connection before confirming"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn send_files(
    conn: &Connection,
    mut send: SendStream,
    mut recv: RecvStream,
    peer: DeviceInfo,
    transfer_id: TransferId,
    entries: &[OfferEntry],
    sources: &HashMap<u32, Source>,
    accept: Accept,
    opts: &SendOptions,
    events: &EventTx,
) -> Result<SendOutcome> {
    let by_id: HashMap<u32, &OfferEntry> = entries
        .iter()
        .filter(|e| e.kind == EntryKind::File)
        .map(|e| (e.file_id, e))
        .collect();

    let mut files = Vec::new();
    let mut queue = VecDeque::new();
    let (mut total_bytes, mut resumed_bytes) = (0u64, 0u64);
    let mut asked = HashSet::with_capacity(accept.files.len());
    for wanted in &accept.files {
        ensure!(
            asked.insert(wanted.file_id),
            "receiver asked for file_id {} twice",
            wanted.file_id
        );
        let entry = by_id
            .get(&wanted.file_id)
            .with_context(|| format!("receiver asked for unknown file_id {}", wanted.file_id))?;
        let source = sources
            .get(&wanted.file_id)
            .context("no source for file")?
            .clone();
        let count = chunk_count(entry.size, entry.chunk_size);
        let have = ChunkBitmap::from_ranges(count, &wanted.have)?;
        let file = files.len();
        for index in 0..count {
            let send = !have.get(index);
            if !send {
                resumed_bytes +=
                    u64::from(chunk_len(entry.size, entry.chunk_size, index).unwrap_or(0));
            }
            queue.push_back(Work { file, index, send });
        }
        total_bytes += entry.size;
        files.push(SendFile::new(
            wanted.file_id,
            source,
            entry.size,
            entry.chunk_size,
            count,
        ));
    }

    emit(
        events,
        Event::TransferStarted {
            transfer_id,
            direction: Direction::Send,
            peer: peer.clone(),
            total_bytes,
            resumed_bytes,
        },
    );

    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel::<Control>();
    let writer = tokio::spawn(async move {
        while let Some(msg) = ctl_rx.recv().await {
            if write_control(&mut send, &msg).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });

    let queue_len = queue.len();
    let shared = Arc::new(Shared {
        transfer_id,
        files,
        queue: Mutex::new(queue),
        work_added: Notify::new(),
        done: AtomicBool::new(false),
        halted: AtomicBool::new(false),
        ctl: ctl_tx,
        events: events.clone(),
        bytes_done: AtomicU64::new(resumed_bytes),
        total_bytes,
        chunks_sent: AtomicU64::new(0),
        abort_after_chunks: opts.abort_after_chunks,
        failure: Mutex::new(None),
    });

    // Empty files have no chunks to hash, so their root is known now.
    for file in shared.files.iter().filter(|f| f.count == 0) {
        let root = file.empty_root();
        shared.send_ctl(Control::FileDone(FileDone {
            transfer_id,
            file_id: file.file_id,
            root,
        }));
    }

    let workers: Vec<_> = (0..opts.streams)
        .map(|_| tokio::spawn(data_worker(conn.clone(), shared.clone())))
        .collect();

    let mut retries: HashMap<u32, u32> = HashMap::new();
    // A chunk only fails its check if memory or a disk flips bits, so a
    // receiver asking again and again is broken or hostile.
    let max_nacks = 1_000 + queue_len / 4;
    let mut nacks = 0usize;
    let result = loop {
        match read_control(&mut recv).await {
            Ok(Some(Control::ChunkNack(nack))) => {
                nacks += 1;
                if nacks > max_nacks {
                    break Err(anyhow!("{} keeps asking for chunks again", peer.name));
                }
                tracing::warn!(
                    file_id = nack.file_id,
                    index = nack.index,
                    "receiver asked for a chunk again"
                );
                shared.requeue_chunk(nack.file_id, nack.index);
            }
            Ok(Some(Control::FileResult(r))) if !r.ok => {
                let tries = retries.entry(r.file_id).or_default();
                *tries += 1;
                if *tries > MAX_FILE_RETRIES {
                    break Err(anyhow!("file {} kept failing verification", r.file_id));
                }
                shared.resend_file(r.file_id);
            }
            Ok(Some(Control::FileResult(_))) => {}
            Ok(Some(Control::TransferDone(_))) => break Ok(()),
            Ok(Some(Control::Cancel(_))) => {
                break Err(anyhow!("{} cancelled the transfer", peer.name));
            }
            Ok(Some(Control::Error(e))) => {
                break Err(anyhow!(
                    "receiver error {:?}: {}",
                    e.code,
                    peer_text(&e.message)
                ));
            }
            Ok(Some(other)) => tracing::debug!("ignoring control message {}", kind(&other)),
            Ok(None) => {
                break Err(shared
                    .failure()
                    .unwrap_or_else(|| anyhow!("receiver closed the connection")));
            }
            Err(err) => break Err(shared.failure().unwrap_or(err)),
        }
    };

    shared.finish();
    for worker in workers {
        let _ = worker.await;
    }
    drop(shared);
    let _ = writer.await;

    result.map(|()| SendOutcome {
        transfer_id,
        peer,
        total_bytes,
        resumed_bytes,
    })
}

#[derive(Debug, Clone, Copy)]
struct Work {
    file: usize,
    index: u64,
    /// false: only read and hash it (the receiver already has it).
    send: bool,
}

struct Shared {
    transfer_id: TransferId,
    files: Vec<SendFile>,
    queue: Mutex<VecDeque<Work>>,
    work_added: Notify,
    done: AtomicBool,
    /// Set by `abort_after_chunks`: hand out no more work.
    halted: AtomicBool,
    ctl: mpsc::UnboundedSender<Control>,
    events: EventTx,
    bytes_done: AtomicU64,
    total_bytes: u64,
    chunks_sent: AtomicU64,
    abort_after_chunks: Option<u64>,
    failure: Mutex<Option<String>>,
}

impl Shared {
    async fn next_work(&self) -> Option<Work> {
        loop {
            let notified = self.work_added.notified();
            tokio::pin!(notified);
            // Register before checking, so a push in between is not missed.
            notified.as_mut().enable();
            if self.halted.load(Ordering::Acquire) {
                return None;
            }
            if let Some(work) = self.queue.lock().expect("queue lock").pop_front() {
                return Some(work);
            }
            if self.done.load(Ordering::Acquire) {
                return None;
            }
            notified.await;
        }
    }

    fn push(&self, work: impl IntoIterator<Item = Work>) {
        self.queue.lock().expect("queue lock").extend(work);
        self.work_added.notify_waiters();
    }

    fn file_index(&self, file_id: u32) -> Option<usize> {
        self.files.iter().position(|f| f.file_id == file_id)
    }

    fn requeue_chunk(&self, file_id: u32, index: u64) {
        if let Some(file) = self.file_index(file_id)
            && index < self.files[file].count
        {
            self.push([Work {
                file,
                index,
                send: true,
            }]);
        }
    }

    fn resend_file(&self, file_id: u32) {
        let Some(file) = self.file_index(file_id) else {
            return;
        };
        let f = &self.files[file];
        self.bytes_done.fetch_sub(
            f.size.min(self.bytes_done.load(Ordering::Relaxed)),
            Ordering::Relaxed,
        );
        self.push((0..f.count).map(|index| Work {
            file,
            index,
            send: true,
        }));
        // The receiver forgot the root along with the data.
        if let Some(root) = f.root() {
            self.send_ctl(Control::FileDone(FileDone {
                transfer_id: self.transfer_id,
                file_id,
                root,
            }));
        }
    }

    fn finish(&self) {
        self.done.store(true, Ordering::Release);
        self.work_added.notify_waiters();
    }

    fn send_ctl(&self, msg: Control) {
        let _ = self.ctl.send(msg);
    }

    /// Records the first fatal error and drops the connection.
    fn fail(&self, conn: &Connection, message: String) {
        let mut failure = self.failure.lock().expect("failure lock");
        if failure.is_none() {
            tracing::warn!("send failed: {message}");
            conn.close(VarInt::from_u32(CLOSE_ERROR), message.as_bytes());
            *failure = Some(message);
        }
    }

    fn failure(&self) -> Option<anyhow::Error> {
        self.failure
            .lock()
            .expect("failure lock")
            .clone()
            .map(|m| anyhow!(m))
    }

    async fn chunk_sent(&self, conn: &Connection, len: u64) {
        let done = self.bytes_done.fetch_add(len, Ordering::Relaxed) + len;
        emit(
            &self.events,
            Event::Progress {
                transfer_id: self.transfer_id,
                direction: Direction::Send,
                bytes_done: done.min(self.total_bytes),
                total_bytes: self.total_bytes,
            },
        );
        let sent = self.chunks_sent.fetch_add(1, Ordering::Relaxed) + 1;
        if self.abort_after_chunks == Some(sent) {
            // Stop handing out work, let the chunks already written land,
            // then drop the link like a Wi-Fi outage mid-transfer.
            self.halted.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_millis(300)).await;
            self.fail(conn, format!("stopped on purpose after {sent} chunks"));
        }
    }
}

async fn data_worker(conn: Connection, shared: Arc<Shared>) {
    if let Err(err) = data_worker_inner(&conn, &shared).await
        && !shared.done.load(Ordering::Acquire)
    {
        shared.fail(&conn, format!("{err:#}"));
    }
}

async fn data_worker_inner(conn: &Connection, shared: &Shared) -> Result<()> {
    let mut stream = conn.open_uni().await?;
    stream.write_all(&[STREAM_KIND_DATA]).await?;
    let mut buf = Vec::new();
    while let Some(work) = shared.next_work().await {
        let file = &shared.files[work.file];
        let len = chunk_len(file.size, file.chunk_size, work.index)
            .context("chunk index past end of file")?;
        let offset = chunk_offset(work.index, file.chunk_size);
        let source = file.source.clone();
        let data = std::mem::take(&mut buf);
        let (data, hash) = spawn_blocking(move || -> io::Result<(Vec<u8>, [u8; 32])> {
            let mut data = data;
            data.resize(len as usize, 0);
            source.read_at(&mut data, offset)?;
            let hash = chunk_hash(&data);
            Ok((data, hash))
        })
        .await?
        .with_context(|| format!("reading {}", file.source.label()))?;

        if let Some(root) = file.record_hash(work.index, hash)? {
            shared.send_ctl(Control::FileDone(FileDone {
                transfer_id: shared.transfer_id,
                file_id: file.file_id,
                root,
            }));
        }
        if work.send {
            let header = ChunkHeader {
                transfer_id: shared.transfer_id,
                file_id: file.file_id,
                index: work.index,
                len,
                hash,
            };
            stream
                .write_all(&encode_frame(&header, MAX_CHUNK_HEADER_FRAME)?)
                .await?;
            stream.write_all(&data).await?;
            shared.chunk_sent(conn, u64::from(len)).await;
        }
        buf = data;
    }
    stream.finish()?;
    Ok(())
}

/// One file being sent.
struct SendFile {
    file_id: u32,
    source: Source,
    size: u64,
    chunk_size: u32,
    count: u64,
    hashes: Mutex<HashState>,
}

struct HashState {
    hashes: Vec<Option<[u8; 32]>>,
    missing: u64,
    root: Option<[u8; 32]>,
}

impl SendFile {
    fn new(file_id: u32, source: Source, size: u64, chunk_size: u32, count: u64) -> Self {
        Self {
            file_id,
            source,
            size,
            chunk_size,
            count,
            hashes: Mutex::new(HashState {
                hashes: vec![None; count as usize],
                missing: count,
                root: None,
            }),
        }
    }

    fn empty_root(&self) -> [u8; 32] {
        let root = root_hash(std::iter::empty::<&[u8; 32]>());
        self.hashes.lock().expect("hash lock").root = Some(root);
        root
    }

    fn root(&self) -> Option<[u8; 32]> {
        self.hashes.lock().expect("hash lock").root
    }

    /// Stores a chunk's hash. Returns the file's root the moment the last
    /// missing hash arrives. Fails if a chunk's content changed.
    fn record_hash(&self, index: u64, hash: [u8; 32]) -> Result<Option<[u8; 32]>> {
        let mut state = self.hashes.lock().expect("hash lock");
        match state.hashes[index as usize] {
            Some(previous) if previous != hash => {
                bail!("{} changed while it was being sent", self.source.label())
            }
            Some(_) => Ok(None),
            None => {
                state.hashes[index as usize] = Some(hash);
                state.missing -= 1;
                if state.missing > 0 {
                    return Ok(None);
                }
                let root = root_hash(
                    state
                        .hashes
                        .iter()
                        .map(|h| h.as_ref().expect("every hash is known")),
                );
                state.root = Some(root);
                Ok(Some(root))
            }
        }
    }
}

fn random_transfer_id() -> Result<TransferId> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow!("the system random number generator failed"))?;
    Ok(TransferId(bytes))
}

type Manifest = (OfferPayload, HashMap<u32, Source>);

/// One file of a send of paths: where it is, its path in the transfer and
/// its size. For senders outside this crate (the app hands these to a
/// browser engine).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedFile {
    pub path: PathBuf,
    pub rel_path: String,
    pub size: u64,
}

/// The files a send of `paths` holds, found the way a send finds them:
/// folders walked and top-level names made unique. Empty folders are left
/// out.
pub fn list_files(paths: &[PathBuf]) -> Result<Vec<ListedFile>> {
    let (offer, sources) = build_manifest(paths, DEFAULT_CHUNK_SIZE)?;
    let OfferPayload::Files { entries, .. } = offer else {
        return Ok(Vec::new());
    };
    Ok(entries
        .into_iter()
        .filter(|e| e.kind == EntryKind::File)
        .filter_map(|e| match sources.get(&e.file_id)? {
            Source::Path(path) => Some(ListedFile {
                path: path.clone(),
                rel_path: e.rel_path,
                size: e.size,
            }),
            Source::Open(..) => None,
        })
        .collect())
}

/// Turns the picked files and folders into offer entries and remembers each
/// file's real path. Symlinks inside folders are skipped, so a folder can
/// never leak files from outside it.
fn build_manifest(paths: &[PathBuf], chunk_size: u32) -> Result<Manifest> {
    let mut builder = ManifestBuilder {
        chunk_size,
        ..ManifestBuilder::default()
    };
    for path in paths {
        let meta = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        builder.check_size()?;
        let name = path
            .file_name()
            .with_context(|| format!("{} has no file name", path.display()))?
            .to_string_lossy()
            .into_owned();
        let name = builder.top_name(&name);
        if meta.is_dir() {
            builder.add_dir(path, name)?;
        } else if meta.is_file() {
            builder.add_file(Source::Path(path.clone()), name, &meta)?;
        } else {
            bail!("{} is not a file or folder", path.display());
        }
    }
    builder.finish(chunk_size)
}

/// The manifest for files that are already open. Each is sent under its
/// given name, at the top level.
fn build_open_manifest(files: &[OpenFile], chunk_size: u32) -> Result<Manifest> {
    let mut builder = ManifestBuilder {
        chunk_size,
        ..ManifestBuilder::default()
    };
    for open in files {
        builder.check_size()?;
        let meta = open
            .file
            .metadata()
            .with_context(|| format!("cannot read {}", open.name))?;
        // A stream (say, from a cloud app) cannot be read at any offset.
        ensure!(
            meta.is_file(),
            "{} cannot be read directly. Save it on this device first, then send it.",
            open.name
        );
        let name = builder.top_name(&one_component(&open.name));
        let source = Source::Open(open.file.clone(), name.clone());
        builder.add_file(source, name, &meta)?;
    }
    builder.finish(chunk_size)
}

/// A display name from another app as one safe file name: some apps put
/// whole paths or control characters in it.
fn one_component(name: &str) -> String {
    let last = name
        .rsplit(['/', '\\'])
        .find(|part| !part.trim().is_empty())
        .unwrap_or_default();
    let flat: String = last
        .chars()
        .map(|c| if c.is_control() { '_' } else { c })
        .collect();
    let mut flat = flat.trim().to_owned();
    // Too long for most file systems: keep the start and the extension.
    const MAX: usize = 200;
    if flat.len() > MAX {
        let ext = Path::new(&flat)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .filter(|e| e.len() <= 16)
            .unwrap_or_default();
        let mut cut = MAX - ext.len() - 1;
        while !flat.is_char_boundary(cut) {
            cut -= 1;
        }
        flat.truncate(cut);
        if !ext.is_empty() {
            flat = format!("{flat}.{ext}");
        }
    }
    onedrop_proto::path::sanitize_component(&flat).unwrap_or_else(|_| "file".to_owned())
}

impl ManifestBuilder {
    /// Checks the totals and settles the chunk size.
    fn finish(mut self, chunk_size: u32) -> Result<Manifest> {
        self.check_size()?;
        // Very large transfers get larger chunks, to stay under the receiver's
        // chunk limit.
        let fitted = fit_chunk_size(&self.entries, chunk_size)?;
        for e in self.entries.iter_mut() {
            if e.kind == EntryKind::File {
                e.chunk_size = fitted;
            }
        }
        Ok((
            OfferPayload::Files {
                entries: self.entries,
                total_bytes: self.total,
            },
            self.sources,
        ))
    }
}

/// The smallest chunk size from `preferred` up that keeps the whole offer
/// within [`MAX_CHUNKS_PER_OFFER`].
fn fit_chunk_size(entries: &[OfferEntry], preferred: u32) -> Result<u32> {
    let mut size = preferred;
    loop {
        let chunks: u64 = entries
            .iter()
            .filter(|e| e.kind == EntryKind::File)
            .map(|e| chunk_count(e.size, size))
            .sum();
        if chunks <= MAX_CHUNKS_PER_OFFER {
            return Ok(size);
        }
        if size >= MAX_CHUNK_SIZE {
            bail!("this is too much for one transfer; send it in parts");
        }
        size = (size * 2).min(MAX_CHUNK_SIZE);
    }
}

#[derive(Default)]
struct ManifestBuilder {
    entries: Vec<OfferEntry>,
    sources: HashMap<u32, Source>,
    total: u64,
    chunk_size: u32,
    /// Top-level names taken so far.
    tops: HashSet<String>,
}

impl ManifestBuilder {
    /// `name`, or `name (1)`, `name (2)`, ... if an earlier top-level item
    /// has it: files picked from different folders may share a name.
    fn top_name(&mut self, name: &str) -> String {
        let mut n = 0;
        loop {
            let candidate = if n == 0 {
                name.to_owned()
            } else {
                crate::fsio::numbered(Path::new(name), n)
                    .to_string_lossy()
                    .into_owned()
            };
            if self.tops.insert(candidate.clone()) {
                return candidate;
            }
            n += 1;
        }
    }

    fn check_size(&self) -> Result<()> {
        ensure!(
            self.entries.len() <= MAX_OFFER_ENTRIES,
            "more than {MAX_OFFER_ENTRIES} files and folders; send them in parts"
        );
        Ok(())
    }

    fn next_id(&self) -> Result<u32> {
        u32::try_from(self.entries.len()).context("too many files in one transfer")
    }

    fn add_file(&mut self, source: Source, rel_path: String, meta: &fs::Metadata) -> Result<()> {
        let file_id = self.next_id()?;
        self.entries.push(OfferEntry {
            file_id,
            rel_path,
            kind: EntryKind::File,
            size: meta.len(),
            modified_unix_ms: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| i64::try_from(d.as_millis()).ok()),
            mime: None,
            chunk_size: self.chunk_size,
        });
        self.sources.insert(file_id, source);
        self.total += meta.len();
        Ok(())
    }

    fn add_dir(&mut self, dir: &Path, rel_path: String) -> Result<()> {
        let file_id = self.next_id()?;
        self.entries.push(OfferEntry {
            file_id,
            rel_path: rel_path.clone(),
            kind: EntryKind::Dir,
            size: 0,
            modified_unix_ms: None,
            mime: None,
            chunk_size: self.chunk_size,
        });
        let mut children = fs::read_dir(dir)
            .with_context(|| format!("cannot list {}", dir.display()))?
            .collect::<io::Result<Vec<_>>>()?;
        children.sort_by_key(|c| c.file_name());
        for child in children {
            self.check_size()?;
            let name = child.file_name().to_string_lossy().into_owned();
            if SKIPPED_NAMES.contains(&name.as_str()) {
                continue;
            }
            let kind = child.file_type()?;
            let child_rel = format!("{rel_path}/{name}");
            if kind.is_dir() {
                self.add_dir(&child.path(), child_rel)?;
            } else if kind.is_file() {
                self.add_file(Source::Path(child.path()), child_rel, &child.metadata()?)?;
            }
            // Symlinks and special files are skipped.
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn list_files_walks_folders() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("Photos");
        std::fs::create_dir_all(top.join("2026/empty")).unwrap();
        std::fs::write(top.join("2026/a.jpg"), b"abc").unwrap();
        std::fs::write(dir.path().join("note.txt"), b"hello").unwrap();
        let mut got = super::list_files(&[top, dir.path().join("note.txt")]).unwrap();
        got.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let rels: Vec<_> = got.iter().map(|f| (f.rel_path.as_str(), f.size)).collect();
        assert_eq!(rels, [("Photos/2026/a.jpg", 3), ("note.txt", 5)]);
    }

    use super::one_component;

    #[test]
    fn names_from_other_apps_become_one_file_name() {
        assert_eq!(one_component("Holiday photo.jpg"), "Holiday photo.jpg");
        assert_eq!(one_component("/storage/emulated/0/DCIM/a.jpg"), "a.jpg");
        assert_eq!(one_component("folder\\b.txt"), "b.txt");
        assert_eq!(one_component("bad\nname.txt"), "bad_name.txt");
        assert_eq!(one_component("..."), "file");
        assert_eq!(one_component("/"), "file");
        assert_eq!(one_component(""), "file");
        let long = one_component(&format!("{}.mp4", "é".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".mp4"), "{long}");
    }
}
