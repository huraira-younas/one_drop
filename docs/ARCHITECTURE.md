# One Drop — Architecture

## Overview

Maqsad: **same Wi‑Fi / LAN** pe devices ke darmiyan text, files aur folders share karna. File kisi bhi type ki ho sakti hai aur size MBs se GBs tak.

**Tay shuda faisle:**
- Stack: **Tauri 2 + Rust core + React/TypeScript**
- Platforms **pehle din se**: macOS, Windows, Linux, **Android, iOS**
- Web: **Hosted website** (WebRTC + signaling server). Offline QR share link nahi banega.

Zaroori shartein:
- **Easy to connect**: app kholo aur doosra device khud nazar aa jaye. Na account chahiye, na setup.
- **Fast**: LAN ki poori speed use ho. Gigabit Ethernet pe ≈ 110 MB/s, Wi‑Fi 5/6 pe 30–100+ MB/s.
- **Reliable**: koi chunk corrupt ya miss na ho. Connection toote to transfer wahin se **resume** ho.
- **Ek codebase**: ek UI aur ek core engine, har platform pe.

Note: "packet drop" ko TCP/QUIC khud retransmission se handle kar lete hain. Hamari asal zimmedari **application level reliability** hai: chunking, hash verify, resume aur backpressure.

---

## 1. Features

**v1 (sab platforms)**
- Nearby devices ki auto list, naam aur icon ke saath (e.g. "Blue Fox · MacBook").
- Kya bhej sakte hain: multiple files, poora folder (structure ke saath), text/clipboard, links.
- File kisi bhi size ki ho, memory flat rahe. Streaming se kaam hoga, poori file kabhi RAM mein load nahi hogi.
- Receiver pe **Accept / Decline** prompt. "Trusted devices" se auto-accept.
- Progress, speed aur ETA. Pause / resume / cancel. Transfer queue.
- Connection toote to auto reconnect aur **resume** wahin se.
- Har chunk aur poori file ka hash verify (BLAKE3).
- History (kya bheja, kya mila). Save location choose karna.
- Desktop: tray / menu‑bar app, background mein chale, notifications.
- Mobile: transfer ke dauran notification ke saath progress (Android foreground service).
- QR code / 6‑digit code se manual connect, jab auto discovery fail ho.

**Web (hosted website)**
- Browser ↔ browser, kuch install nahi karna. WebRTC P2P se jata hai, data server se nahi guzarta.
- Browser ↔ One Drop app (desktop ya mobile).

**Baad mein**
- OS share sheet ("Share to One Drop": iOS share extension, Android share intent).
- Windows right‑click "Send with One Drop".
- Clipboard sync, ek saath multiple receivers, Urdu/English i18n.

---

## 2. High-level Architecture

```
┌──────────────────────── UI (React + TypeScript, ek hi codebase) ────────────────────────┐
│  Desktop: mac/win/linux (Tauri)  │  Mobile: Android/iOS (Tauri)  │  Website (browser)    │
└────────────────┬───────────────────────────────────────────────────────┬────────────────┘
                 │  Transport interface (TS): neeche kya hai, UI ko farq nahi padta
       ┌─────────▼──────────┐                                  ┌──────────▼──────────┐
       │ NativeAdapter       │                                  │ WebRtcAdapter       │
       │ (Tauri IPC → Rust)  │                                  │ (browser WebRTC)    │
       └─────────┬──────────┘                                  └──────────┬──────────┘
┌────────────────▼────────────────────┐                                   │ proto + BLAKE3
│ onedrop-core (Rust library)          │                                   │ WASM se reuse
│  • Discovery (mDNS, UDP multicast)   │                                   │
│  • Transport (QUIC + WebRTC bridge)  │◄──────── Signaling Server ───────►│
│  • Transfer engine (chunk/resume)    │       (WebSocket: sirf "kaun kahan
│  • Identity & crypto                 │        hai" + SDP/ICE, file data nahi)
│  • Storage (SQLite + resume journal) │
└────────────────┬────────────────────┘
                 │ mobile pe zaroori native kaam
┌────────────────▼────────────────────┐
│ tauri-plugin-onedrop (Kotlin/Swift)  │
│  • Android NSD + MulticastLock       │
│  • iOS Bonjour (NWBrowser)           │
│  • File pick/save streams            │
│  • Foreground service / bg task      │
└─────────────────────────────────────┘
```

**Connection matrix**

| Kaun ↔ kaun | Discovery | Data path | Internet chahiye? |
|---|---|---|---|
| App ↔ App (desktop/mobile) | mDNS/Bonjour/NSD + UDP multicast (+ subnet scan) | **QUIC direct** (sab se fast) | Nahi |
| Browser ↔ Browser | Signaling server (same public IP = same room, ya room code) | WebRTC DataChannel (LAN pe direct) | Sirf signaling ke liye |
| Browser ↔ App | Signaling server (online ho to app bhi room join karti hai) | WebRTC DataChannel | Sirf signaling ke liye |

---

## 3. Discovery: "easy to connect"

Discovery ki layers hain. Upar wali fail ho to neeche wali try hoti hai:
1. **mDNS / DNS-SD**: service `_onedrop._udp`. TXT record mein `device_id`, naam, device type, protocol version, port aur cert fingerprint.
   - Desktop pe Rust `mdns-sd`.
   - **Android** pe `NsdManager` aur `WifiManager.MulticastLock`. Lock ke baghair Android multicast packets drop kar deta hai.
   - **iOS** pe `NWBrowser`/Bonjour (native plugin). Info.plist mein `NSBonjourServices` aur `NSLocalNetworkUsageDescription` dalna hai.
2. **UDP multicast announce** (custom group + port), kyunke kuch routers mDNS mein gadbad karte hain. iOS pe raw multicast ke liye Apple se `com.apple.developer.networking.multicast` entitlement maangna padta hai. **Yeh request jaldi bhejni hai**, approval mein waqt lagta hai. Jab tak entitlement na mile, iOS sirf Bonjour pe chalega.
3. **Subnet scan fallback**: /24 range pe hamara port check karna, jab multicast blocked ho.
4. **QR code / short code**: QR mein `ip:port + fingerprint + one-time token` hota hai. Scan karo aur seedha connect ho jao, MITM se bhi bachao. Mobile camera se scan karna sab se easy rasta hai.
5. Manual IP (aakhri option).

Online/offline: har 2–5 sec heartbeat bheji jati hai. 15 sec tak jawab na aaye to device list se hata do.
Agar public Wi‑Fi pe "AP isolation" ho (devices aapas mein baat nahi kar sakte), to UI saaf batayegi: "Yeh network devices ko aapas mein connect nahi hone deta. Hotspot use karein."

---

## 4. Transport & Transfer Protocol (dil ka hissa)

**App ↔ App: QUIC** (Rust `quinn`, pure Rust, desktop aur mobile dono pe chalta hai)
- TLS 1.3 built‑in hai, is liye encryption muft milti hai. Ek connection mein multiple parallel streams aur congestion control.
- Connection migration: Wi‑Fi IP badal jaye tab bhi connection zinda rehta hai.
- Tuning: bade flow-control windows (16–64 MB), UDP GSO/GRO on, bade socket buffers.
- Fallback: TCP + TLS (`rustls`), agar kisi network pe UDP blocked ho (Phase 3).

**Protocol layout** (versioned, binary: `postcard`, length‑prefixed)
- **Control stream** (bi‑directional):
  - `Hello` (version, device info)
  - `Offer` (manifest: files, relative paths, sizes, mime)
  - `Accept` (kaun si files aur resume info) ya `Decline`
  - `Pause` / `Resume` / `Cancel`, aur aakhir mein `Complete`
  - Chhota text seedha control message mein jata hai.
- **Data streams** (N parallel, adaptive 2–8): har chunk ek header `{transfer_id, file_id, offset, len, blake3}` aur bytes ka hota hai.

**Reliability engine**
- Chunk size adaptive hai (1–8 MB). Har chunk ka BLAKE3 hash check hota hai. Mismatch ho to sirf woh chunk dobara aata hai.
- Receiver ka flow:
  1. Pehle disk space check
  2. File **preallocate**
  3. Chunks apne offsets pe likho (out‑of‑order bhi theek hai)
  4. End pe poori file ka hash verify
  5. `fsync`
  6. Temp file se final naam pe **atomic rename**

  Is tarah adhoori file kabhi "complete" nazar nahi aayegi.
- **Resume**: har adhoori file ke saath ek chhoti **sidecar journal** file hoti hai. Har stored chunk ka 40-byte record (index + hash) us mein append hota hai, is liye 100 GB file pe bhi bada bitmap baar baar nahi likhna padta. Resume pe receiver har claimed chunk ko dobara parh ke hash karta hai aur sirf sahi chunks rakhta hai. Reconnect pe `Accept` ke saath "mere paas yeh hai" jata hai, aur sender sirf missing chunks bhejta hai. App restart ke baad bhi resume hota hai.
- **Backpressure**: QUIC flow control aur bounded queues. Memory flat rehti hai, chahe file 100 GB ki ho.
- **Bahut saari chhoti files** (e.g. 10k files ka folder): inhe ek stream pe batch kar ke bhejo, har file ka alag handshake nahi.
- **Compression** (optional zstd): sirf compressible files pe (txt, csv, code). jpg/mp4/zip pe skip.
- Transfer ke dauran system ko **sleep se roko** (desktop keep‑awake, Android wake lock).
- Network change detect ho to auto reconnect aur resume.

**Mobile ke khaas masle**
- **Android**: `content://` URIs ko Rust seedha nahi parh sakta. Plugin file descriptor khol ke Rust ko deta hai. Lambe transfers **foreground service** (`dataSync` type) mein chalte hain, notification ke saath. Received files MediaStore/Downloads mein save hoti hain.
- **iOS**: background mein app jaldi suspend ho jati hai. Plugin `beginBackgroundTask` se thoda waqt leta hai. UI bata deti hai: "Bade transfer ke dauran app khuli rakhein." Received files app ke Documents (Files app mein nazar aate hain) ya Photos mein save hoti hain.

**Browser path: WebRTC DataChannel**
- Reliable aur ordered channels, 2–4 parallel. Har message 64–256 KB ka. Backpressure `bufferedAmountLowThreshold` se.
- Bade files browser ki RAM mein nahi rakhe jate. **File System Access API** (Chrome/Edge) ya **OPFS** (Safari/Firefox) ke zariye seedha disk pe stream hote hain.
- Same protocol messages aur BLAKE3 browser mein bhi. Rust `onedrop-proto` ko **WASM** mein compile kar ke reuse karte hain (ek codebase).
- App ki taraf WebRTC Rust mein (`str0m` ya `webrtc-rs`). Isi se browser ↔ app possible hota hai.

---

## 5. Security

- Pehli baar app chale to device keypair aur self‑signed cert banta hai. `device_id = hash(public key)`.
- QUIC TLS mein custom verifier hota hai. Cert fingerprint ko discovery/QR wale fingerprint se **pin** karte hain (TOFU: trust on first use).
- Pehli pairing pe dono screens pe same 6-digit verification code dikhta hai jise verify karna hai. Is se MITM se bachao hota hai, khaas kar public Wi‑Fi pe.
- TLS crypto abhi `ring` se hai (X25519 key exchange), kyunke yeh Android/iOS pe cmake ke baghair compile hota hai. Phase 3 mein `aws-lc-rs` pe jayenge taake post-quantum (ML-KEM) key exchange mile.
- Receiver ki approval ke baghair kuch save nahi hota.
- Filename sanitization: `../`, absolute paths, Windows reserved names (`CON`, `NUL`…) aur lambe paths, sab block ya fix hote hain.
- Web: signaling WSS pe hoti hai, room codes random hote hain, aur WebRTC DTLS se encrypted hota hai.

---

## 6. Signaling Server (website aur browser ↔ app ke liye)

- Rust `axum` WebSocket server (core wali language hi).
- Kaam: rooms banana (same public IP pe auto room, ya manual room code), peers ki list, aur SDP/ICE relay karna.
- **File data kabhi server pe nahi aata**, is liye server bohot sasta aur scalable hai.
- Docker image. Shuru mein ek chhota VPS/Fly.io kaafi hai. Scale ke liye Redis pub/sub ke saath horizontal instances.
- Website (static React build) CDN pe (Cloudflare Pages / Vercel). Domain aur HTTPS zaroori hain.
- TURN relay v1 mein nahi, kyunke product hi "same network" ka hai. STUN sirf public candidates ke liye.

---

## 7. Production readiness

- **Permissions**:
  - macOS 15+ aur iOS: "Local Network" permission (Info.plist entries).
  - Android: `INTERNET`, `ACCESS_WIFI_STATE`, `CHANGE_WIFI_MULTICAST_STATE`, `FOREGROUND_SERVICE_DATA_SYNC`, `POST_NOTIFICATIONS`.
  - Windows installer khud firewall rule add karega.
- **Packaging/Signing**:
  - macOS notarization (Developer ID, universal arm64+x64)
  - Windows code signing (MSI/NSIS)
  - Linux AppImage + .deb + .rpm
  - Android AAB (Play Store) + APK
  - iOS TestFlight/App Store

  Apple Developer account ($99/yr) mac aur iOS dono ke liye chahiye.
- **Auto‑update**: desktop pe signed updates (Tauri updater). Mobile store se update hota hai.
- **Observability**: `tracing` logs (local file) aur opt‑in crash reports (Sentry). Koi personal data nahi.
- **CI/CD**: GitHub Actions matrix. Desktop: mac/win/linux × x64/arm64. Android: Linux runner. iOS: macOS runner. Har ek build, test, sign aur release hota hai.
- **Testing**:
  - Unit aur property tests: chunking, resume bitmap, manifest.
  - Protocol parsers ki fuzzing (`cargo-fuzz`).
  - Network chaos: Linux `tc netem` se 1–10% packet loss, latency, aur beech mein link kaatna. Transfer phir bhi complete hona chahiye aur hash match hona chahiye.
  - Web E2E: Playwright (Chrome, Firefox, WebKit).
  - Real devices pe benchmarks: Mac ↔ Windows ↔ Android ↔ iPhone, 1 GB / 10 GB / 10k chhoti files.
- **Performance targets**:
  - Gigabit Ethernet saturate ho.
  - Memory < ~150 MB (desktop) aur < ~80 MB (mobile), chahe file kitni badi ho.
  - Beech mein disconnect ho jaye to < 5 sec mein resume.

---

## 8. Final Stack

| Layer | Choice |
|---|---|
| Core engine | **Rust**: `tokio`, `quinn`, `rustls`, `mdns-sd`, `blake3`, `postcard`, `ring`, `rusqlite` (history), `str0m`/`webrtc-rs` |
| App shell (desktop + mobile) | **Tauri 2** |
| Mobile native bits | Custom `tauri-plugin-onedrop` (Kotlin + Swift) |
| UI | **React + TypeScript + Vite + Tailwind**, mobile-first responsive |
| Browser engine | WebRTC + Rust→WASM (`wasm-bindgen`) |
| Signaling | Rust `axum` WebSocket |
| Storage | SQLite (history, trusted devices) + sidecar resume journal |
| Monorepo | Cargo workspace + pnpm workspaces |

---

## 9. Repo Structure

```
one_drop/
├── crates/
│   ├── onedrop-proto/         # messages, manifest, chunk logic (IO‑free, WASM‑compatible)
│   ├── onedrop-core/          # discovery, QUIC, WebRTC bridge, transfer engine, crypto, storage
│   ├── onedrop-wasm/          # browser ke liye proto + blake3 bindings
│   ├── onedrop-cli/           # headless CLI (testing, benchmarks)
│   ├── onedrop-signal/        # signaling server (axum)
│   └── tauri-plugin-onedrop/  # Rust side + android/ (Kotlin) + ios/ (Swift)
├── apps/
│   └── client/                # React UI → web build + Tauri (src-tauri/: desktop + android + ios)
├── packages/
│   └── transport/             # TS Transport interface + NativeAdapter + WebRtcAdapter
├── docs/
│   ├── ARCHITECTURE.md
│   └── PROTOCOL.md
└── .github/workflows/
```

---

## 10. Roadmap

- **Phase 0: Core PoC** (zyada tar mukammal, 2026-12-17)
  - [x] `onedrop-proto`, `onedrop-core` aur `onedrop-cli` (`onedrop id / list / receive / send`).
  - [x] mDNS discovery: naam se device dhoondo, fingerprint khud pin ho.
  - [x] QUIC + mutual TLS + fingerprint pinning, 4 parallel data streams.
  - [x] Per-chunk BLAKE3, root hash, atomic rename, resume (connection kaat ke dobara bhejne pe sirf baaqi data).
  - [x] Same Mac pe benchmark (loopback, release build): 1 GB ≈ 150 MB/s, memory ≈ 150 MB (4 streams). macOS pe limit har UDP packet ka system call hai.
  - [x] `onedrop-core` Android (`aarch64-linux-android`) aur iOS (`aarch64-apple-ios`) ke liye compile hota hai.
  - [ ] Do alag machines (Mac ↔ Windows) asal Wi‑Fi pe, 10 GB file, beech mein Wi‑Fi off/on.
  - [ ] Linux pe `tc netem` packet-loss test.
  - [ ] UDP multicast announce aur subnet scan fallback (abhi sirf mDNS hai).
  - [ ] iOS multicast entitlement ki request Apple ko bhejna.
- **Phase 1: App MVP (5 platforms)**
  - Tauri app: mac/win/linux/android/ios.
  - Device list, files/folder/text bhejna, accept/decline, progress, history.
  - Desktop pe tray, mobile pe QR scan.
  - Mobile plugin: NSD/Bonjour, file streams, foreground service.
- **Phase 2: Website**
  - Signaling server deploy.
  - Web client (browser ↔ browser).
  - App ka WebRTC bridge (browser ↔ app).
- **Phase 3: Hardening**
  - Signing/notarization, store releases, auto‑update.
  - TCP fallback, chaos tests, crash reporting, i18n.
- **Phase 4: OS integration**
  - Share sheet/extension, Windows context menu, clipboard sync, multi‑receiver.

---

---

Wire format aur messages ki detail: [PROTOCOL.md](PROTOCOL.md)
