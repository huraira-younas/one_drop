<div align="center">

<img src="assets/brand/icon.svg" width="96" height="96" alt="One Drop app icon">

# One Drop

**Send anything to the devices around you. No cloud, no account, no size limit.**

Text, links, files and whole folders go straight from one device to another over your Wi‑Fi or LAN, encrypted and checked piece by piece.

![Platforms](https://img.shields.io/badge/platforms-macOS%20·%20Android%20·%20iOS-2563EB)
![Tauri 2](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-2024-CE422B?logo=rust&logoColor=white)
![React 19](https://img.shields.io/badge/React-19-149ECA?logo=react&logoColor=white)
![Status](https://img.shields.io/badge/status-in%20development-F59E0B)

[Features](#features) · [Screenshots](#screenshots) · [How it works](#how-it-works) · [Build from source](#build-from-source) · [CLI](#command-line) · [Roadmap](#roadmap)

</div>

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/nearby-dark.png">
  <img alt="One Drop on macOS: nearby devices on a radar, with a send panel and live transfers" src="docs/images/nearby-light.png">
</picture>

## Features

- **Finds devices on its own.** Open the app and nearby devices appear on the radar. No pairing codes to type and no setup. You can also connect by IP address.
- **Any file, any size.** Send one file, many files or a whole folder with its structure. Files are streamed, so even very large ones keep memory use low.
- **Text and links too.** Send a note or a link, and copy it on the other side with one tap.
- **Private.** Every transfer is encrypted with TLS 1.3 over QUIC, and each device is identified by its certificate fingerprint. Both screens show the same 6‑digit code, so you know you reached the right device.
- **You stay in control.** Nothing is saved until the receiver taps Accept. Mark a device as trusted to accept from it automatically.
- **Verified and resumable.** Every chunk is checked with a BLAKE3 hash. If the connection drops, the transfer picks up where it stopped.
- **Works offline.** Everything stays on your local network. No internet connection is needed.
- **Clear progress.** Live speed and time left, pause, resume and cancel, plus a history of everything you sent and received.
- **Light and dark.** Follows your system theme, with layouts made for desktop and phone.

## Screenshots

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/offer-dark.png">
        <img alt="Incoming transfer with a 6-digit verification code and Accept and Decline buttons" src="docs/images/offer-light.png">
      </picture>
      <p align="center"><b>Accept with a matching code</b></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/transfers-dark.png">
        <img alt="Transfers screen with progress, speed, pause and resume" src="docs/images/transfers-light.png">
      </picture>
      <p align="center"><b>Live transfers</b></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/history-dark.png">
        <img alt="History of sent and received items" src="docs/images/history-light.png">
      </picture>
      <p align="center"><b>History</b></p>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png">
        <img alt="Settings for device name, appearance and who can find this device" src="docs/images/settings-light.png">
      </picture>
      <p align="center"><b>Settings</b></p>
    </td>
  </tr>
</table>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/phone-nearby-dark.png">
    <img alt="One Drop on a phone: nearby devices" src="docs/images/phone-nearby-light.png" width="260">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/phone-offer-dark.png">
    <img alt="One Drop on a phone: incoming transfer" src="docs/images/phone-offer-light.png" width="260">
  </picture>
  &nbsp;
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/phone-transfers-dark.png">
    <img alt="One Drop on a phone: transfers" src="docs/images/phone-transfers-light.png" width="260">
  </picture>
</p>

<p align="center"><sub>Screens from the browser preview (<code>npm run web</code>), which runs the real interface on sample data.</sub></p>

## Platforms

| Platform | Status | Notes |
|---|---|---|
| macOS | ✅ Works | Tested on Apple silicon. |
| Android | ✅ Works | Tested on the emulator (API 36). |
| iOS | ✅ Works | Tested in the simulator (iOS 27). |
| Windows | 🛠 Planned | Not built yet. |
| Linux | 🛠 Planned | Not built yet. |
| Web | 🛠 Planned | Browser version over WebRTC, see [Roadmap](#roadmap). |

### Known limitations

- **QR code:** the app shows a QR code, but phones cannot open it yet. Connect by address instead.
- **Sending from Android:** text works, but files picked on the phone cannot be read yet. Receiving works.
- **Received files on Android** stay inside the app's own storage, not in Downloads.
- **Phones** cannot choose a folder to send, change the save folder, or open a received file yet.
- **Real iPhones:** discovery was tested only in the simulator. On a real iPhone, finding devices needs Apple's multicast entitlement or a native Bonjour bridge. Connecting by address does not.
- **Background transfers:** keep the app open on phones until a transfer finishes.
- **Desktop:** no menu bar icon, notifications or sleep prevention yet.

## How it works

```mermaid
sequenceDiagram
    autonumber
    participant S as Sender
    participant R as Receiver
    R-->>S: mDNS: _onedrop._udp (name, id, fingerprint, port)
    S->>R: QUIC + TLS 1.3, both certificates pinned by fingerprint
    S->>R: Hello, then Offer (names, sizes, chunk size)
    Note over S,R: Both screens show the same 6-digit code
    R->>S: Accept (and the chunks it already has, for resume)
    loop On parallel data streams
        S->>R: Chunk + BLAKE3 hash
        R->>R: Check hash, write at its offset
    end
    S->>R: FileDone (root hash)
    R->>R: Match root hash, fsync, rename to the real name
    R->>S: FileResult, then TransferDone
```

- **Discovery:** each device announces itself over mDNS as `_onedrop._udp`. The record carries its id, name, kind and certificate fingerprint.
- **Connection:** QUIC on UDP port `47820`. If that port is busy, the app picks a free one and announces it.
- **Integrity:** the receiver writes into `<save folder>/.onedrop-partial/` and checks every chunk. A file gets its real name only after its whole-file hash matches, so a half-written file never shows up as finished.
- **Resume:** a small journal next to each partial file records the chunks that arrived. When the sender tries again, only the missing chunks travel.
- **Speed:** on one Mac over loopback, a 1 GB file moves at about 150 MB/s with flat memory use.

### Architecture

```mermaid
flowchart TB
    UI["React UI<br/>desktop, phone, browser preview"] -- Tauri IPC --> APP["Tauri app<br/>engine, settings, history"]
    APP --> CORE["onedrop-core<br/>identity, mDNS, QUIC,<br/>send and receive, resume"]
    CLI["onedrop CLI"] --> CORE
    CORE --> PROTO["onedrop-proto<br/>messages, framing,<br/>chunks, paths"]
```

One Rust engine and one React interface run on every platform. The protocol crate does no I/O, so it can later run in the browser through WebAssembly.

More detail: [Architecture](docs/ARCHITECTURE.md) · [Protocol](docs/PROTOCOL.md)

### Where files are saved

| Platform | Folder |
|---|---|
| macOS | `~/Downloads/One Drop` (you can change it in Settings) |
| iOS | The app's `Documents` folder, shown in the Files app |
| Android | The app's own `Received` folder |

## Build from source

There is no published release yet.

### Requirements

| For | You need |
|---|---|
| Everything | [Rust](https://rustup.rs) (the pinned toolchain and mobile targets install themselves) and Node.js 22.12+ with npm |
| macOS and iOS | Xcode. The first `tauri ios` run may also install `xcodegen` and `libimobiledevice` with Homebrew. |
| Android | Android SDK and NDK, and JDK 21 |

```bash
git clone git@github.com:huraira-younas/one_drop.git
cd one_drop
npm install
```

### Desktop

```bash
npm run dev      # run the app; it reloads when the UI changes
npm run build    # release bundle (.app and .dmg) in target/release/bundle
```

### Browser preview

```bash
npm run web      # the interface on sample data at http://localhost:1420
```

Add `?phone` to the address to see the phone layout, or `?blocked` to see the Local Network warning.

### Android

Run these from `apps/client`:

```bash
export ANDROID_HOME="$HOME/Library/Android/sdk"
export NDK_HOME="$ANDROID_HOME/ndk/<version>"
export JAVA_HOME="<path to JDK 21>"
```

```bash
npx tauri android dev                  # on a running emulator or a connected phone
npx tauri android build --apk --debug
```

The APK is written to `apps/client/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk`.

### iOS

Run these from `apps/client`:

```bash
npx tauri ios dev "iPhone 17"                      # in the simulator
npx tauri ios build --debug --target aarch64-sim
```

The app is written to `apps/client/src-tauri/gen/apple/build/arm64-sim/One Drop.app`. Install it with `xcrun simctl install booted <path>`.

### Checks

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm run check    # TypeScript
```

## Command line

The `onedrop` CLI uses the same engine as the app, and the two can send to each other. It is handy for testing and benchmarks.

```bash
cargo build --release -p onedrop-cli     # binary: target/release/onedrop
```

On the receiving machine:

```bash
onedrop receive
```

It prints its name, address and fingerprint, then saves to `~/Downloads/One Drop` (change it with `--dir`). It asks before each transfer; add `--yes` to accept everything.

On the sending machine:

```bash
onedrop list
```

```bash
onedrop send ~/Movies/trip.mp4 ~/Pictures/album --to "blue fox"
```

```bash
onedrop send --text "Meeting at 5, Room 3" --to "blue fox"
```

- `--to` takes a device name (or part of it), an id, an IP, or `IP:PORT`.
- If mDNS is blocked on your network, pass the address and fingerprint: `--to 192.168.1.8:47820 --fp <fingerprint>`. `onedrop id` prints the fingerprint.
- Check that both sides show the same verification code.
- If a transfer breaks, run the same command again. Data that already arrived is not sent again.

## Permissions and troubleshooting

- **macOS** asks for Local Network access the first time. If it is off, the app shows a banner with a button that opens System Settings.
- **iOS** asks for Local Network access the first time.
- **Firewalls** may ask to allow UDP port `47820`.
- **A device does not appear?** Both devices must be on the same network, and some guest or public Wi‑Fi networks block devices from seeing each other. Try **Connect by address** or a phone hotspot.
- **Android emulator:** the emulator sits behind its own NAT. To send to it from the Mac, forward a port and turn off the emulator's Wi‑Fi so replies take the forwarded path:

  ```bash
  adb emu redir add udp:47821:47820
  ```

  ```bash
  adb shell svc wifi disable
  ```

  Then send to `127.0.0.1:47821`. Afterwards, run `adb shell svc wifi enable` and `adb emu redir del udp:47821`.
- **iOS simulator** shares the Mac's network, so you can send to `127.0.0.1:<app port>` directly.

## Project structure

```
apps/client/            React + TypeScript interface, shared by desktop, phone and the browser preview
  src/                  screens, dialogs, styles, and the sample-data engine for the preview
  src-tauri/            Tauri 2 app in Rust: engine, commands, settings, history
    gen/android/        Android project (Gradle)
    gen/apple/          iOS project (Xcode)
crates/
  onedrop-proto/        wire protocol: messages, framing, chunk and resume logic (no I/O, WebAssembly-ready)
  onedrop-core/         engine: identity, QUIC with pinned TLS, mDNS, send and receive, resume
  onedrop-cli/          the onedrop command: id, list, receive, send
assets/brand/           app and tray icons (SVG)
docs/                   architecture, protocol and README images
```

## Roadmap

- [x] **Phase 0: core engine and CLI.** Discovery, encrypted QUIC transfers, chunk hashing and resume.
- [ ] **Phase 1: apps.** Done: macOS, Android and iOS apps with sending, receiving, progress and history. Next: phone file access, QR connect, background transfers, menu bar icon, and Windows and Linux builds.
- [ ] **Phase 2: website.** Browser to browser and browser to app over WebRTC, with a small signaling server.
- [ ] **Phase 3: hardening.** Signing, store releases, auto-update, TCP fallback, network chaos tests.
- [ ] **Phase 4: system integration.** Share sheet, Windows context menu, clipboard sync, several receivers at once.

The full plan is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#10-roadmap).
