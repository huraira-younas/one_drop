# One Drop — Architecture

## Overview

Goal: share text, files and folders between devices on the **same Wi‑Fi or LAN**. Files can be of any type and any size, from megabytes to many gigabytes.

**Decisions:**
- Stack: **Tauri 2 + a Rust core + React/TypeScript**
- Platforms **from day one**: macOS, Windows, Linux, **Android, iOS**
- Web: a **hosted website** (WebRTC, found through public Nostr relays; see [WEBSITE.md](WEBSITE.md)). There is no offline QR share link.

Requirements:
- **Easy to connect:** open the app and the other device shows up. No account, no setup.
- **Fast:** use the full speed of the LAN. About 110 MB/s on gigabit Ethernet, 30–100+ MB/s on Wi‑Fi 5/6.
- **Reliable:** no chunk is lost or corrupted. If the connection drops, the transfer **resumes** where it stopped.
- **One codebase:** one UI and one core engine on every platform.

Note: QUIC (like TCP) already retransmits lost packets. Our job is **application-level reliability**: chunking, hash checks, resume and backpressure.

---

## 1. Features

**v1 (all platforms)**
- An automatic list of nearby devices with a name and icon (for example "Blue Fox · MacBook").
- What you can send: several files, a whole folder (with its structure), text, links.
- Files of any size with flat memory use. Everything is streamed; a file is never loaded into RAM whole.
- An **Accept / Decline** prompt on the receiver. Auto-accept from trusted devices.
- Progress, speed and time left. Pause, resume and cancel. A transfer queue.
- Automatic reconnect and **resume** after a dropped connection.
- A hash check (BLAKE3) for every chunk and every whole file.
- History of what was sent and received. A choice of save folder.
- Desktop: a tray / menu bar app that runs in the background, with notifications.
- Desktop: **Quick Drop**, a panel under the menu bar or tray icon. Its page (`panel.html`) runs no engine: the main window's page sends it each snapshot (browsers included) over Tauri events (`panel-hello`, `panel-state`) and runs what it asks for (`panel-ask`, `panel-answer`). Files dropped on it are allowed through the same `WindowEvent::DragDrop` list as the main window. If the main page stays silent, it uses the app's own `state` events.
- Mobile: progress in a notification during transfers (Android foreground service).
- Manual connect by QR code or address when discovery fails.

**Web (hosted website)**
- Browser ↔ browser with nothing to install. Data goes peer to peer over WebRTC, never through the server.
- Browser ↔ One Drop app (desktop or mobile).

**Later**
- OS share sheet ("Share to One Drop": iOS share extension, Android share intent).
- Windows right-click "Send with One Drop".
- Clipboard sync, several receivers at once, Urdu/English UI.

---

## 2. High-level architecture

```
┌──────────────────────── UI (React + TypeScript, one codebase) ──────────────────────────┐
│  Desktop: mac/win/linux (Tauri)  │  Mobile: Android/iOS (Tauri)  │  Website (browser)    │
└────────────────┬───────────────────────────────────────────────────────┬────────────────┘
                 │  Transport interface (TS): the UI does not care what is underneath
       ┌─────────▼──────────┐                                  ┌──────────▼──────────┐
       │ NativeAdapter       │                                  │ WebRtcAdapter       │
       │ (Tauri IPC → Rust)  │                                  │ (browser WebRTC)    │
       └─────────┬──────────┘                                  └──────────┬──────────┘
┌────────────────▼────────────────────┐                                   │ engine in TypeScript
│ onedrop-core (Rust library)          │                                   │ (src/web)
│  • Discovery (mDNS, LAN beacon)      │                                   │
│  • Transport (QUIC + WebRTC bridge)  │◄────────── Nostr relays ─────────►│
│  • Transfer engine (chunks, resume)  │       (encrypted: only "who is
│  • Identity and crypto               │        where" + SDP/ICE, no file data)
│  • Storage (settings, history,       │
│    resume journal)                   │
└────────────────┬────────────────────┘
                 │ native work that mobile needs
┌────────────────▼────────────────────┐
│ tauri-plugin-onedrop (Kotlin/Swift)  │
│  • Android NSD + MulticastLock       │
│  • iOS Bonjour (NWBrowser)           │
│  • File pick/save streams            │
│  • Foreground service / bg task      │
└─────────────────────────────────────┘
```

**Connection matrix**

| Who ↔ who | Discovery | Data path | Internet needed? |
|---|---|---|---|
| App ↔ app (desktop/mobile) | mDNS/Bonjour/NSD + LAN beacon (broadcast + subnet sweep) | **Direct QUIC** (fastest) | No |
| Browser ↔ browser | Nostr relays (same public IP = same room, or a room code) | WebRTC DataChannel (direct on the LAN) | Only to find each other |
| Browser ↔ app | Nostr relays (the app's web view joins the same rooms) | WebRTC DataChannel | Only to find each other |

---

## 3. Discovery: "easy to connect"

Discovery has layers. If one fails, the next one is tried:
1. **mDNS / DNS-SD:** service `_onedrop._udp`. The TXT record carries the device id, name, device kind, protocol version, port and certificate fingerprint.
   - Desktop uses the Rust `mdns-sd` crate.
   - **Android** needs a `WifiManager.MulticastLock`; without it Android drops multicast packets. (Done: the app holds the lock while it runs.) A native `NsdManager` bridge is the fallback if `mdns-sd` is not enough on some phones.
   - **iOS** needs `NSBonjourServices` and `NSLocalNetworkUsageDescription` in Info.plist (done). On real iPhones, raw multicast sockets need Apple's `com.apple.developer.networking.multicast` entitlement, so the iOS app does not use `mdns-sd`: `crates/onedrop-core/src/bonjour.rs` advertises and browses through the system's DNS-SD service (`DNSServiceRegister` / `Browse` / `Resolve` / `GetAddrInfo` in libSystem), which publishes the same `_onedrop._udp` records. (Done; on macOS it is used when `ONEDROP_BONJOUR` is set, and an ignored test checks that both sides see each other.)
2. **LAN beacon** on UDP port 47821, because some routers break mDNS: devices ask "who is here?" by broadcast on each local network and visible devices answer by unicast (`crates/onedrop-core/src/beacon.rs`, format in `PROTOCOL.md` §3.2). Answers are never larger than the question, rate limited for each asker, and only for askers on the device's own networks; only answers from the beacon port on those networks are believed. iPhones skip the broadcast (it needs Apple's multicast entitlement) and rely on the sweep below. *(Done.)*
3. **Subnet sweep:** the same question by unicast to every address of the local /24, at start, after 10 s and every minute, for networks that drop broadcast too. *(Done.)*
   **Leaving:** a device is listed while any source sees it, except that the beacon is the heartbeat: once it stops hearing a device it saw (about 16 s), the device goes, even if mDNS still has it cached (mDNS keeps a device that left without a goodbye for minutes). mDNS is then asked to re-check it. Devices only mDNS sees are re-checked every 15 s.
4. **QR code:** the QR holds `ip:port` and the fingerprint. Scanning it connects directly, with MITM protection. Scanning with a phone camera is the easiest path. Phones scan it in **Connect a device** (the barcode-scanner plugin; on Android it uses Google Play services), or with the system camera: the QR is an `onedrop://ip:port?fp=…` link, which the deep-link plugin hands to the app on every platform. Because any page or app can open such a link, a link adds the device without counting as a check. (Done.)
5. **Manual address** as the last resort. *(Done.)*

Online/offline: a heartbeat every 2–5 s. A device that is silent for 15 s leaves the list.
If public Wi‑Fi uses "AP isolation" (devices cannot reach each other), the UI says so clearly: "This network does not let devices connect to each other. Try a hotspot."

---

## 4. Transport and transfer protocol (the core)

**App ↔ app: QUIC** (Rust `quinn`, pure Rust, runs on desktop and mobile)
- TLS 1.3 is built in, so encryption comes for free. Many parallel streams and congestion control on one connection.
- Connection migration: the connection survives a Wi‑Fi IP change.
- Tuning: large flow-control windows (16–64 MB), UDP GSO/GRO, large socket buffers.
- Fallback: TCP + TLS (`rustls`) where a network blocks UDP (Phase 3).

**Protocol layout** (versioned, binary: `postcard`, length-prefixed)
- **Control stream** (bidirectional):
  - `Hello` (version, device info)
  - `Offer` (manifest: files, relative paths, sizes, MIME types)
  - `Accept` (which files, plus resume info) or `Decline`
  - `Pause` / `Resume` / `Cancel`, and finally `TransferDone`
  - Short text travels inside the control message itself.
- **Data streams** (several in parallel): each chunk is a header `{transfer_id, file_id, index, len, blake3}` followed by its bytes.

**Reliability engine**
- Every chunk's BLAKE3 hash is checked. On a mismatch, only that chunk is sent again.
- Receiver flow:
  1. Check free disk space
  2. **Preallocate** the file
  3. Write chunks at their offsets (out of order is fine)
  4. Verify the whole-file hash at the end
  5. `fsync`
  6. **Atomic rename** from the temporary file to the final name

  This way a half-written file never looks "complete".
- **Resume:** every partial file has a small **sidecar journal**. Each stored chunk appends a 40-byte record (index + hash), so even a 100 GB file never rewrites a large bitmap. On resume, the receiver re-reads and re-hashes every claimed chunk and keeps only the good ones. On reconnect, `Accept` says "I already have these", and the sender sends only what is missing. Resume also works after an app restart.
- **Backpressure:** QUIC flow control and bounded queues. Memory stays flat even for a 100 GB file.
- **Many small files** (for example a folder of 10k files): batched on shared streams, with no per-file handshake.
- **Compression** (optional zstd): only for compressible files (txt, csv, code). Skipped for jpg/mp4/zip.
- **Keep the system awake** during transfers (desktop keep-awake, Android wake lock).
- Reconnect and resume automatically when the network changes.

**Mobile specifics**
- **Android:** Rust cannot read `content://` URIs directly. The plugin opens a file descriptor and hands it to Rust. Long transfers run in a **foreground service** (`dataSync` type) with a notification. Received files go to `Download/One Drop`. *(Today: picked files are sent through `OneDropPlugin.kt`, which opens each with `ACTION_OPEN_DOCUMENT` and hands Rust the file descriptor; the core reads it at any offset like a path. Received files go to `Download/One Drop` on Android 11 and later (older versions use the app's folder on shared storage) and open in other apps through a `FileProvider` limited to those two folders. Shared links must be `content://` links from other apps; anything that resolves into the app's private storage is refused. While files move, `TransferService` runs as a `dataSync` foreground service with a notification and holds a partial wake lock and a Wi‑Fi lock. Files and text shared from other apps arrive through `ACTION_SEND` / `ACTION_SEND_MULTIPLE` and wait in the engine until the user picks a device.)*
- **iOS:** apps are suspended quickly in the background. The plugin asks for extra time with `beginBackgroundTask`, and the UI says: "Keep the app open during large transfers." Received files go to the app's Documents folder (visible in the Files app) or to Photos. *(Today: Documents, with Files app sharing turned on.)*

**Browser path: WebRTC DataChannel** (built; details in [WEBSITE.md](WEBSITE.md))
- A `ctl` channel for control messages and one reliable, ordered channel per transfer. Pieces of up to 64 KB. Backpressure through `bufferedAmount` and acknowledgements every 2 MB, with at most 16 MB in flight.
- Large files are not held in browser memory. They stream to the page's private storage (**OPFS**) and are then handed to the browser's download; several files become one `.zip`.
- The browser engine is TypeScript (`apps/client/src/web/`); WebRTC already encrypts and checks every message, so it does not use the app's QUIC protocol or the WASM build of `onedrop-proto`.
- In the app, the same engine runs in the web view and passes received bytes to Rust, which saves them with the app's rules. This is what makes browser ↔ app possible without WebRTC in Rust.

---

## 5. Security

- On first launch, the app creates a device key pair and a self-signed certificate. `device_id = hash(public key)`.
- QUIC TLS uses a custom verifier. The certificate fingerprint is **pinned** to the one from discovery or the QR code (TOFU: trust on first use).
- On the first pairing, both screens show the same 6-digit verification code for the user to compare. This protects against MITM, especially on public Wi‑Fi. The code mixes in a random nonce from each side, with the sender committing to its nonce first, so an attacker in the middle cannot make the codes match (see PROTOCOL.md §2). The sender's user compares the code before the first send to a device, and the offer (file names included) leaves only after a yes; the receiver shows its code while the sender checks.
- TLS crypto currently uses `ring` (X25519 key exchange), because it builds for Android and iOS without cmake. Phase 3 moves to `aws-lc-rs` for post-quantum (ML-KEM) key exchange.
- Nothing is saved without the receiver's approval, or a trusted device with auto-accept on. Trust is stored by certificate; a new device that borrows a trusted name gets a warning and cannot be trusted from that dialog.
- File name sanitization: `../`, absolute paths, drive letters, Windows reserved names (`CON`, `NUL`, `CONIN$`…), invisible bidi characters and overlong paths are all blocked or fixed. Names are NFC-normalized; entries that would land on the same name, such as case-only twins on a case-insensitive disk, get numbered names.
- Saving never merges or overwrites: each received top-level folder becomes a new folder, files get numbered names, and the save folder may not be home, a system folder or a settings folder. Folders are created without following symbolic links. A resumed transfer goes back to its folder only if that folder's file system identity is unchanged.
- Received files carry the OS download mark (macOS quarantine, Windows Zone.Identifier). **Open** launches only types that are just shown (pictures, video, sound, PDF, text, office documents); everything else, unknown types included, is revealed in its folder instead.
- Before a transfer is accepted, a peer gets a 2 MiB window, no data streams and short timeouts; new addresses must answer a QUIC retry, and the receiver caps TLS handshakes (64, 8 per address, 5 s each), connections from untrusted devices (24, 6 per address), waiting offers from untrusted devices (4, 2 per device), large offers from untrusted devices being read (64 MiB in all), offer size (100,000 entries, 2M chunks) and peer-supplied strings. Trusted devices are exempt from all but the short handshake cap, so strangers cannot lock them out.
- Desktop updates: the app installs only packages signed with the project's minisign key (`requireSignedVersion`, so the signature also names the version), downloaded from the GitHub release. Phones update by installing the new release.
- Web: room messages are AES-GCM encrypted with a key derived from the room name, room codes are random, WebRTC is encrypted with DTLS, and a signature over both DTLS fingerprints proves each device's key, which the 6-digit code is made from (see WEBSITE.md).

---

## 6. Signaling (for the website and browser ↔ app)

- Planned as an `axum` WebSocket server; built instead on **public Nostr relays**, so the website is only static files and there is no server to run.
- Rooms: an automatic room per public IP (found with STUN), or a room per random code. The relays see a topic hash and AES-GCM ciphertext; a network room's key comes from the public IP, so it is only as private as the network itself (see [WEBSITE.md](WEBSITE.md#privacy)).
- **File data never touches a relay.**
- The website (static React build) is served by GitHub Pages, built by `.github/workflows/pages.yml`.
- No TURN relay, because the product is about "the same network". STUN only for public candidates.

---

## 7. Production readiness

- **Permissions:**
  - macOS 15+ and iOS: "Local Network" permission (Info.plist entries).
  - Android: `INTERNET`, `ACCESS_NETWORK_STATE`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_MULTICAST_STATE`, and later `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`.
  - The Windows installer adds its own firewall rule.
- **Packaging and signing:**
  - macOS notarization (Developer ID, universal arm64 + x64)
  - Windows code signing (MSI/NSIS)
  - Linux AppImage + .deb + .rpm
  - Android AAB (Play Store) + APK
  - iOS TestFlight / App Store

  An Apple Developer account ($99/year) is needed for both macOS and iOS.
- **Auto-update:** signed updates on desktop (Tauri updater). Mobile updates come from the stores.
- **Observability:** `tracing` logs (local file) and opt-in crash reports (Sentry). No personal data.
- **CI/CD:** a GitHub Actions matrix. Desktop: mac/win/linux × x64/arm64. Android: Linux runner. iOS: macOS runner. Each one builds, tests, signs and releases.
- **Testing:**
  - Unit and property tests: chunking, resume bitmap, manifest.
  - Fuzzing of the protocol parsers (`cargo-fuzz`).
  - Network chaos: 1–10% packet loss, latency and cut links with Linux `tc netem`. Transfers must still finish with matching hashes.
  - Web end-to-end tests: Playwright (Chrome, Firefox, WebKit).
  - Benchmarks on real devices: Mac ↔ Windows ↔ Android ↔ iPhone, with 1 GB, 10 GB and 10k small files.
- **Performance targets:**
  - Saturate gigabit Ethernet.
  - Memory under ~150 MB on desktop and under ~80 MB on mobile, whatever the file size.
  - Resume within 5 s after a disconnect.

---

## 8. Stack

| Layer | Choice |
|---|---|
| Core engine | **Rust**: `tokio`, `quinn`, `rustls`, `ring`, `mdns-sd`, `blake3`, `postcard`; later `str0m`/`webrtc-rs` for WebRTC |
| App shell (desktop + mobile) | **Tauri 2** |
| Mobile native parts | Today: small changes in the generated Android/iOS projects. Later: a `tauri-plugin-onedrop` plugin (Kotlin + Swift) |
| UI | **React 19 + TypeScript + Vite**, plain CSS, mobile-first and responsive |
| Browser engine | WebRTC in TypeScript, `@noble/curves` for relay signatures, `uqr` for QR codes |
| Signaling | Public Nostr relays (ephemeral events), STUN |
| Storage | JSON files (settings, history, trusted devices) + a sidecar resume journal per partial file |
| Monorepo | Cargo workspace + npm workspaces |

---

## 9. Repository layout

What exists today, plus the parts that are planned (marked *planned*):

```
one_drop/
├── crates/
│   ├── onedrop-proto/         # messages, manifest, chunk logic (no I/O, WASM-ready)
│   ├── onedrop-core/          # discovery, QUIC, transfer engine, crypto, resume
│   ├── onedrop-cli/           # headless CLI (testing, benchmarks)
│   └── tauri-plugin-onedrop/  # planned: Rust side + android/ (Kotlin) + ios/ (Swift)
├── apps/
│   └── client/                # React UI → website + Tauri (src/web/: browser engine; src-tauri/: desktop, gen/android, gen/apple)
├── assets/brand/              # icons
├── docs/
│   ├── ARCHITECTURE.md
│   ├── PROTOCOL.md
│   ├── WEBSITE.md
│   └── images/                # README screenshots
└── .github/workflows/         # release.yml (apps), pages.yml (website)
```

---

## 10. Roadmap

- **Phase 0: core proof of concept** (mostly done, 2026-12-17)
  - [x] `onedrop-proto`, `onedrop-core` and `onedrop-cli` (`onedrop id / list / receive / send`).
  - [x] mDNS discovery: find a device by name, with its fingerprint pinned automatically.
  - [x] QUIC + mutual TLS + fingerprint pinning, 4 parallel data streams.
  - [x] Per-chunk BLAKE3, root hash, atomic rename, resume (after a cut connection, only the remaining data is sent).
  - [x] Benchmark on one Mac (loopback, release build): 1 GB at about 150 MB/s, memory about 150 MB (4 streams). On macOS the limit is one system call per UDP packet.
  - [x] `onedrop-core` builds for Android (`aarch64-linux-android`) and iOS (`aarch64-apple-ios`).
  - [ ] Two separate machines (Mac ↔ Windows) on real Wi‑Fi, a 10 GB file, Wi‑Fi turned off and on mid-transfer.
  - [x] Packet-loss test with `tc netem` on Linux (`scripts/chaos.sh`, run by CI on every push).
  - [x] LAN beacon (broadcast and /24 unicast sweep) beside mDNS.
  - [ ] Request the iOS multicast entitlement from Apple.
- **Phase 1: app MVP (5 platforms)**
  - [x] Tauri app on macOS, with the Radar UI in light and dark themes.
  - [x] Android app (tested on the emulator) and iOS app (tested in the simulator).
  - [x] Device list, sending files, folders and text, accept/decline with a verification code, progress, history.
  - [x] macOS Local Network permission check with a banner.
  - [x] Windows and Linux builds (built and released by CI; not yet tried on real machines).
  - [x] Desktop tray / menu bar, notifications, keep-awake (`caffeinate` on macOS, `SetThreadExecutionState` on Windows, `systemd-inhibit` on Linux).
  - [x] Quick Drop panel from the menu bar or tray icon, on the system's frosted material (macOS, Windows).
  - [x] QR connect from phones.
  - [x] Android file access (`content://`) and Downloads.
  - [x] Android foreground service and share target.
  - [ ] Mobile native work: iOS background task, Bonjour bridge or multicast entitlement for real iPhones.
  - [ ] Tests on real phones.
- **Phase 2: website** (done, 2026-12-18)
  - [x] Signaling through public Nostr relays (no server to deploy).
  - [x] Web client (browser ↔ browser), hosted on GitHub Pages.
  - [x] Browser engine in the app's web view (browser ↔ app), saving through Rust.
- **Phase 3: hardening**
  - Signing/notarization, store releases, auto-update.
  - TCP fallback, chaos tests, crash reporting, i18n.
- **Phase 4: OS integration**
  - [x] Several receivers: one pick, the same send started to each picked device (apps through Rust, browsers through the browser engine, which reads the app's picked files through `web_sources` / `web_read`).
  - [x] Windows Explorer menu ("Send with One Drop", per user, removed by the NSIS uninstaller), Open With and the Dock on a Mac (`CFBundleDocumentTypes`, rank Alternate), and paths on the command line. Explorer starts One Drop once per item; the running copy gathers paths that arrive within 1.5 s into one share.
  - iOS share extension, clipboard sync.

---

Wire format and message details: [PROTOCOL.md](PROTOCOL.md)
