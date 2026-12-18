//! End-to-end transfers over loopback QUIC: folders, empty files, text,
//! a wrong pinned fingerprint, and resume after a dropped connection.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use onedrop_core::events::{self, Event, EventRx};
use onedrop_core::net::{client_endpoint, server_endpoint};
use onedrop_core::receive::{PARTIAL_DIR, Receiver, ReceiverConfig};
use onedrop_core::send::{Payload, SendOptions, send};
use onedrop_core::{Identity, local_device_info};
use onedrop_proto::{DeviceInfo, DeviceKind, Fingerprint};
use tokio::sync::mpsc;

/// Deterministic pseudo-random bytes (xorshift), so tests need no extra deps.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

struct Rig {
    _dir: tempfile::TempDir,
    save_dir: PathBuf,
    src_dir: PathBuf,
    addr: SocketAddr,
    receiver_fp: Fingerprint,
    sender: Identity,
    sender_info: DeviceInfo,
    /// Everything the receiver reported, after the auto-accept hook.
    receiver_events: mpsc::UnboundedReceiver<Event>,
}

/// Starts a receiver that accepts everything, on a random loopback port.
async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let save_dir = dir.path().join("inbox");
    let src_dir = dir.path().join("outbox");
    fs::create_dir_all(&src_dir).unwrap();

    let receiver_id = Identity::generate().unwrap();
    let receiver_fp = receiver_id.fingerprint();
    let endpoint = server_endpoint(&receiver_id, 0).unwrap();
    let port = endpoint.local_addr().unwrap().port();
    let (tx, rx) = events::channel();
    let receiver = Receiver::new(
        endpoint,
        ReceiverConfig {
            save_dir: save_dir.clone(),
            device: local_device_info(&receiver_id, Some("Receiver"), DeviceKind::Cli),
        },
        tx,
    );
    tokio::spawn(async move { receiver.run().await });
    let receiver_events = auto_accept(rx);

    let sender = Identity::generate().unwrap();
    let sender_info = local_device_info(&sender, Some("Sender"), DeviceKind::Cli);
    Rig {
        _dir: dir,
        save_dir,
        src_dir,
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        receiver_fp,
        sender,
        sender_info,
        receiver_events,
    }
}

fn auto_accept(mut rx: EventRx) -> mpsc::UnboundedReceiver<Event> {
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            let event = match event {
                Event::IncomingOffer { respond, .. } => {
                    let _ = respond.send(true);
                    continue;
                }
                other => other,
            };
            let _ = out_tx.send(event);
        }
    });
    out_rx
}

impl Rig {
    async fn send(
        &self,
        payload: Payload,
        opts: &SendOptions,
    ) -> anyhow::Result<onedrop_core::send::SendOutcome> {
        let endpoint = client_endpoint().unwrap();
        let (tx, _rx) = events::channel();
        send(
            &self.sender,
            &self.sender_info,
            &endpoint,
            self.addr,
            Some(self.receiver_fp),
            payload,
            opts,
            &tx,
        )
        .await
    }

    fn write_src(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = self.src_dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    fn partial_files_left(&self) -> usize {
        fs::read_dir(self.save_dir.join(PARTIAL_DIR))
            .map(|d| d.count())
            .unwrap_or(0)
    }
}

fn assert_same(a: &Path, b: &Path) {
    let (x, y) = (fs::read(a).unwrap(), fs::read(b).unwrap());
    assert!(x == y, "{} differs from {}", a.display(), b.display());
}

fn small_chunks() -> SendOptions {
    SendOptions {
        chunk_size: 1 << 16, // 64 KiB: many chunks from small test files
        ..SendOptions::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sends_a_folder_with_everything_in_it() {
    let rig = rig().await;
    let a = rig.write_src("album/a.bin", &noise(1_000_003, 1));
    let b = rig.write_src("album/nested/deeper/b.txt", b"salaam duniya");
    let empty = rig.write_src("album/empty.txt", b"");
    fs::create_dir_all(rig.src_dir.join("album/empty-folder")).unwrap();
    rig.write_src("album/.DS_Store", b"junk");
    let big = rig.write_src("big.bin", &noise(3 << 20, 2));

    let outcome = rig
        .send(
            Payload::Paths(vec![rig.src_dir.join("album"), big.clone()]),
            &small_chunks(),
        )
        .await
        .unwrap();
    assert_eq!(outcome.resumed_bytes, 0);
    assert_eq!(outcome.total_bytes, 1_000_003 + 13 + (3 << 20));

    let inbox = &rig.save_dir;
    assert_same(&a, &inbox.join("album/a.bin"));
    assert_same(&b, &inbox.join("album/nested/deeper/b.txt"));
    assert_same(&empty, &inbox.join("album/empty.txt"));
    assert_same(&big, &inbox.join("big.bin"));
    assert!(inbox.join("album/empty-folder").is_dir());
    assert!(!inbox.join("album/.DS_Store").exists());
    assert_eq!(rig.partial_files_left(), 0);

    // Sending the same file again keeps both copies.
    rig.send(Payload::Paths(vec![big.clone()]), &small_chunks())
        .await
        .unwrap();
    assert_same(&big, &inbox.join("big (1).bin"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sends_text() {
    let mut rig = rig().await;
    rig.send(
        Payload::Text("meeting 5 baje".into()),
        &SendOptions::default(),
    )
    .await
    .unwrap();
    let text = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Event::TextReceived { text, peer }) = rig.receiver_events.recv().await {
                assert_eq!(peer.name, "Sender");
                return text;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(text, "meeting 5 baje");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refuses_a_receiver_with_the_wrong_fingerprint() {
    let rig = rig().await;
    let file = rig.write_src("x.txt", b"secret");
    let endpoint = client_endpoint().unwrap();
    let (tx, _rx) = events::channel();
    let impostor = Fingerprint([0xab; 32]);
    let err = send(
        &rig.sender,
        &rig.sender_info,
        &endpoint,
        rig.addr,
        Some(impostor),
        Payload::Paths(vec![file]),
        &SendOptions::default(),
        &tx,
    )
    .await
    .unwrap_err();
    assert!(format!("{err:#}").contains("connecting"), "{err:#}");
    assert!(!rig.save_dir.join("x.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resumes_after_the_connection_drops() {
    let rig = rig().await;
    let big = rig.write_src("movie.bin", &noise(8 << 20, 3)); // 128 chunks of 64 KiB

    let interrupted = SendOptions {
        abort_after_chunks: Some(40),
        ..small_chunks()
    };
    let err = rig
        .send(Payload::Paths(vec![big.clone()]), &interrupted)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("stopped on purpose"), "{err:#}");
    assert!(!rig.save_dir.join("movie.bin").exists());
    assert!(
        rig.partial_files_left() > 0,
        "partial download should be kept"
    );

    let outcome = rig
        .send(Payload::Paths(vec![big.clone()]), &small_chunks())
        .await
        .unwrap();
    assert!(outcome.resumed_bytes > 0, "nothing was resumed");
    assert!(outcome.resumed_bytes < outcome.total_bytes);
    assert_same(&big, &rig.save_dir.join("movie.bin"));
    assert_eq!(rig.partial_files_left(), 0);
}
