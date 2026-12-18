//! End-to-end transfers over loopback QUIC: folders, empty files, text,
//! a wrong pinned fingerprint, and resume after a dropped connection.

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use onedrop_core::events::{self, Event, EventRx};
use onedrop_core::net::{client_endpoint, server_endpoint};
use onedrop_core::receive::{PARTIAL_DIR, Receiver, ReceiverConfig};
use onedrop_core::send::{OpenFile, Payload, SendOptions, send};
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
            fingerprint: receiver_id.fingerprint(),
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
async fn sends_open_files_under_their_given_names() {
    let rig = rig().await;
    // Like a phone's file picker: an open file whose path says nothing.
    let hidden = rig.src_dir.join("content-1234");
    fs::write(&hidden, noise(700_000, 9)).unwrap();
    let open = OpenFile {
        file: std::sync::Arc::new(fs::File::open(&hidden).unwrap()),
        name: "Holiday photo.jpg".into(),
    };
    rig.send(Payload::Open(vec![open.clone(), open]), &small_chunks())
        .await
        .unwrap();
    assert_same(&hidden, &rig.save_dir.join("Holiday photo.jpg"));
    assert_same(&hidden, &rig.save_dir.join("Holiday photo (1).jpg"));
    assert!(!rig.save_dir.join("content-1234").exists());

    // Two files with one name, from different folders.
    for (dir, seed) in [("one", 1), ("two", 2)] {
        fs::create_dir_all(rig.src_dir.join(dir)).unwrap();
        fs::write(rig.src_dir.join(dir).join("notes.txt"), noise(5_000, seed)).unwrap();
    }
    let twins = vec![
        rig.src_dir.join("one/notes.txt"),
        rig.src_dir.join("two/notes.txt"),
    ];
    rig.send(Payload::Paths(twins), &small_chunks())
        .await
        .unwrap();
    assert_same(
        &rig.src_dir.join("one/notes.txt"),
        &rig.save_dir.join("notes.txt"),
    );
    assert_same(
        &rig.src_dir.join("two/notes.txt"),
        &rig.save_dir.join("notes (1).txt"),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sends_text() {
    let mut rig = rig().await;
    rig.send(
        Payload::Text("Meeting at 5, Room 3".into()),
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
    assert_eq!(text, "Meeting at 5, Room 3");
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
    assert!(
        !rig.save_dir.join(PARTIAL_DIR).exists(),
        "an empty partial folder was left in the save folder"
    );
}

/// A receiver whose offers are answered by `decide`, kept behind an `Arc` so
/// a test can call `cancel` on it.
async fn custom_receiver(
    save_dir: PathBuf,
    decide: bool,
) -> (
    std::sync::Arc<Receiver>,
    SocketAddr,
    Fingerprint,
    mpsc::UnboundedReceiver<Event>,
) {
    let id = Identity::generate().unwrap();
    let fp = id.fingerprint();
    let endpoint = server_endpoint(&id, 0).unwrap();
    let port = endpoint.local_addr().unwrap().port();
    let (tx, mut rx) = events::channel();
    let receiver = std::sync::Arc::new(Receiver::new(
        endpoint,
        ReceiverConfig {
            save_dir,
            device: local_device_info(&id, Some("Receiver"), DeviceKind::Cli),
            fingerprint: id.fingerprint(),
        },
        tx,
    ));
    let run = receiver.clone();
    tokio::spawn(async move { run.run().await });
    let (out_tx, out_rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Event::IncomingOffer { respond, .. } = event {
                let _ = respond.send(decide);
                continue;
            }
            let _ = out_tx.send(event);
        }
    });
    (
        receiver,
        SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        fp,
        out_rx,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_declined_offer_comes_back_as_declined() {
    let dir = tempfile::tempdir().unwrap();
    let (_receiver, addr, fp, _events) = custom_receiver(dir.path().join("inbox"), false).await;
    let sender = Identity::generate().unwrap();
    let info = local_device_info(&sender, Some("Sender"), DeviceKind::Cli);
    let (tx, _rx) = events::channel();
    let err = send(
        &sender,
        &info,
        &client_endpoint().unwrap(),
        addr,
        Some(fp),
        Payload::Text("hello".into()),
        &SendOptions::default(),
        &tx,
    )
    .await
    .unwrap_err();
    let declined = err
        .downcast_ref::<onedrop_core::send::Declined>()
        .unwrap_or_else(|| panic!("expected Declined, got {err:#}"));
    assert_eq!(declined.peer, "Receiver");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_receiver_can_stop_a_transfer_and_it_resumes_later() {
    let dir = tempfile::tempdir().unwrap();
    let save_dir = dir.path().join("inbox");
    let src = dir.path().join("big.bin");
    fs::write(&src, noise(48 << 20, 9)).unwrap();
    let (receiver, addr, fp, mut events) = custom_receiver(save_dir.clone(), true).await;

    // Stop the transfer as soon as the receiver starts it.
    let stopper = {
        let receiver = receiver.clone();
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                if let Event::TransferStarted { transfer_id, .. } = event {
                    assert!(receiver.cancel(transfer_id));
                    return events;
                }
            }
            panic!("no TransferStarted");
        })
    };

    let sender = Identity::generate().unwrap();
    let info = local_device_info(&sender, Some("Sender"), DeviceKind::Cli);
    let opts = small_chunks();
    let attempt = |payload| {
        let (tx, _rx) = events::channel();
        let (sender, info, opts) = (&sender, &info, &opts);
        async move {
            send(
                sender,
                info,
                &client_endpoint().unwrap(),
                addr,
                Some(fp),
                payload,
                opts,
                &tx,
            )
            .await
        }
    };
    let err = attempt(Payload::Paths(vec![src.clone()]))
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("cancelled"),
        "expected a cancel, got {err:#}"
    );
    let mut events = stopper.await.unwrap();
    // Unknown or finished transfers cannot be cancelled.
    assert!(!receiver.cancel(onedrop_proto::TransferId([0; 16])));

    let outcome = attempt(Payload::Paths(vec![src.clone()])).await.unwrap();
    assert_eq!(outcome.total_bytes, 48 << 20);
    assert_same(&src, &save_dir.join("big.bin"));
    while let Ok(event) = events.try_recv() {
        drop(event);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_name_and_folder_apply_to_the_next_transfer() {
    let dir = tempfile::tempdir().unwrap();
    let (receiver, addr, fp, _events) = custom_receiver(dir.path().join("first"), true).await;
    let second = dir.path().join("second");
    receiver.set_save_dir(second.clone());
    let src = dir.path().join("note.txt");
    fs::write(&src, b"hi").unwrap();

    let sender = Identity::generate().unwrap();
    let info = local_device_info(&sender, Some("Sender"), DeviceKind::Cli);
    let renamed = DeviceInfo {
        name: "Renamed".into(),
        ..receiver_info_placeholder(&fp)
    };
    receiver.set_device(renamed);
    let (tx, mut rx) = events::channel();
    let outcome = send(
        &sender,
        &info,
        &client_endpoint().unwrap(),
        addr,
        Some(fp),
        Payload::Paths(vec![src]),
        &SendOptions::default(),
        &tx,
    )
    .await
    .unwrap();
    assert_eq!(outcome.peer.name, "Renamed");
    assert!(second.join("note.txt").exists());
    while rx.try_recv().is_ok() {}
}

/// Device info for the identity behind `fp`, as `local_device_info` makes it.
fn receiver_info_placeholder(fp: &Fingerprint) -> DeviceInfo {
    DeviceInfo {
        id: fp.device_id(),
        name: String::new(),
        kind: DeviceKind::Cli,
        os: onedrop_core::current_os(),
        app_version: onedrop_core::APP_VERSION.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn folders_never_merge_into_existing_ones() {
    let rig = rig().await;
    let a = rig.write_src("album/a.txt", b"new");
    let inbox = &rig.save_dir;
    fs::create_dir_all(inbox.join("album")).unwrap();
    fs::write(inbox.join("album/old.txt"), b"old").unwrap();

    rig.send(
        Payload::Paths(vec![rig.src_dir.join("album")]),
        &small_chunks(),
    )
    .await
    .unwrap();
    assert_same(&a, &inbox.join("album (1)/a.txt"));
    assert!(
        !inbox.join("album/a.txt").exists(),
        "merged into an existing folder"
    );
    assert_eq!(fs::read(inbox.join("album/old.txt")).unwrap(), b"old");

    rig.send(
        Payload::Paths(vec![rig.src_dir.join("album")]),
        &small_chunks(),
    )
    .await
    .unwrap();
    assert_same(&a, &inbox.join("album (2)/a.txt"));
    assert_eq!(rig.partial_files_left(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interrupted_folder_resumes_into_its_own_folder() {
    let rig = rig().await;
    let small = rig.write_src("trip/note.txt", b"first");
    let big = rig.write_src("trip/video.bin", &noise(8 << 20, 7));
    let folder = rig.src_dir.join("trip");

    let interrupted = SendOptions {
        abort_after_chunks: Some(40),
        streams: 1,
        ..small_chunks()
    };
    rig.send(Payload::Paths(vec![folder.clone()]), &interrupted)
        .await
        .unwrap_err();
    assert!(rig.save_dir.join("trip").is_dir());

    let outcome = rig
        .send(Payload::Paths(vec![folder]), &small_chunks())
        .await
        .unwrap();
    assert!(outcome.resumed_bytes > 0, "nothing was resumed");
    assert_same(&small, &rig.save_dir.join("trip/note.txt"));
    assert_same(&big, &rig.save_dir.join("trip/video.bin"));
    assert!(
        !rig.save_dir.join("trip (1)").exists(),
        "resume made a second folder"
    );
    assert!(
        !rig.save_dir.join(PARTIAL_DIR).exists(),
        "notes or partial files were left behind"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_sides_get_the_same_code_and_each_connection_a_new_one() {
    let mut rig = rig().await;
    let mut codes = Vec::new();
    for _ in 0..2 {
        let endpoint = client_endpoint().unwrap();
        let (tx, mut rx) = events::channel();
        send(
            &rig.sender,
            &rig.sender_info,
            &endpoint,
            rig.addr,
            Some(rig.receiver_fp),
            Payload::Text("hi".into()),
            &SendOptions::default(),
            &tx,
        )
        .await
        .unwrap();
        let mut sender_code = None;
        while let Ok(event) = rx.try_recv() {
            if let Event::Connected { code, .. } = event {
                sender_code = Some(code);
            }
        }
        let receiver_code = loop {
            let event = tokio::time::timeout(Duration::from_secs(5), rig.receiver_events.recv())
                .await
                .unwrap()
                .unwrap();
            if let Event::Connected { code, .. } = event {
                break code;
            }
        };
        assert_eq!(sender_code, Some(receiver_code));
        codes.push(receiver_code);
    }
    assert_ne!(
        codes[0], codes[1],
        "the code must change with every connection"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_made_again_with_the_same_name_is_not_filled() {
    let rig = rig().await;
    rig.write_src("proj/a.txt", b"a");
    rig.write_src("proj/big.bin", &noise(4 << 20, 3));
    let folder = rig.src_dir.join("proj");
    let interrupted = SendOptions {
        abort_after_chunks: Some(20),
        streams: 1,
        ..small_chunks()
    };
    rig.send(Payload::Paths(vec![folder.clone()]), &interrupted)
        .await
        .unwrap_err();
    // The user removes the half-done folder and makes their own `proj`.
    fs::remove_dir_all(rig.save_dir.join("proj")).unwrap();
    fs::create_dir(rig.save_dir.join("proj")).unwrap();
    fs::write(rig.save_dir.join("proj/mine.txt"), b"mine").unwrap();

    rig.send(Payload::Paths(vec![folder]), &small_chunks())
        .await
        .unwrap();
    let mine: Vec<_> = fs::read_dir(rig.save_dir.join("proj"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(
        mine,
        ["mine.txt"],
        "the sender added files to the user's folder"
    );
    assert!(rig.save_dir.join("proj (1)/big.bin").is_file());
}

/// Sends text with `confirm` on and answers the code question with `ok`.
async fn send_confirmed(rig: &Rig, ok: bool) -> anyhow::Result<()> {
    let endpoint = client_endpoint().unwrap();
    let (tx, mut rx) = events::channel();
    let opts = SendOptions {
        confirm: true,
        ..SendOptions::default()
    };
    let attempt = send(
        &rig.sender,
        &rig.sender_info,
        &endpoint,
        rig.addr,
        Some(rig.receiver_fp),
        Payload::Text("secret".into()),
        &opts,
        &tx,
    );
    tokio::pin!(attempt);
    let mut asked = false;
    loop {
        tokio::select! {
            r = &mut attempt => {
                assert!(asked, "the code was never shown");
                return r.map(|_| ());
            }
            Some(event) = rx.recv() => {
                if let Event::ConfirmCode { respond, .. } = event {
                    asked = true;
                    let _ = respond.send(ok);
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_leaves_before_the_code_is_confirmed() {
    let mut rig = rig().await;
    send_confirmed(&rig, false).await.unwrap_err();
    // The receiver saw the connection but never an offer or the text.
    let mut events = Vec::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_millis(500), rig.receiver_events.recv()).await
    {
        events.push(event);
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Disconnected { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::TextReceived { .. })),
        "text arrived without a confirmed code"
    );

    send_confirmed(&rig, true).await.unwrap();
    let got = loop {
        match tokio::time::timeout(Duration::from_secs(5), rig.receiver_events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::TextReceived { text, .. } => break text,
            _ => continue,
        }
    };
    assert_eq!(got, "secret");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_offer_is_withdrawn_when_the_sender_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let receiver_id = Identity::generate().unwrap();
    let endpoint = server_endpoint(&receiver_id, 0).unwrap();
    let port = endpoint.local_addr().unwrap().port();
    let (tx, mut rx) = events::channel();
    let receiver = Receiver::new(
        endpoint,
        ReceiverConfig {
            save_dir: dir.path().to_path_buf(),
            device: local_device_info(&receiver_id, Some("Receiver"), DeviceKind::Cli),
            fingerprint: receiver_id.fingerprint(),
        },
        tx,
    );
    tokio::spawn(async move { receiver.run().await });

    let sender = Identity::generate().unwrap();
    let info = local_device_info(&sender, Some("Sender"), DeviceKind::Cli);
    let client = client_endpoint().unwrap();
    let sending = {
        let client = client.clone();
        let fp = receiver_id.fingerprint();
        tokio::spawn(async move {
            let (etx, _erx) = events::channel();
            send(
                &sender,
                &info,
                &client,
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                Some(fp),
                Payload::Text("hello".into()),
                &SendOptions::default(),
                &etx,
            )
            .await
        })
    };
    // Hold the question open, then let the sender give up.
    let question;
    let transfer_id = loop {
        match tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::IncomingOffer { offer, respond, .. } => {
                question = Some(respond);
                break offer.transfer_id;
            }
            _ => continue,
        }
    };
    sending.abort();
    client.close(0u32.into(), b"bye");
    let withdrawn = loop {
        match tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .unwrap()
            .unwrap()
        {
            Event::OfferWithdrawn { transfer_id } => break transfer_id,
            _ => continue,
        }
    };
    assert_eq!(withdrawn, transfer_id);
    drop(question);
}
