<div align="center">

<img src="assets/brand/icon.svg" width="96" height="96" alt="One Drop app icon">

# One Drop

**Send anything to the devices around you. No cloud, no account, no size limit.**

Text, links, files and whole folders go straight from one device to another over your Wi‑Fi or LAN, encrypted and checked piece by piece.

![Platforms](https://img.shields.io/badge/platforms-macOS%20·%20Windows%20·%20Linux%20·%20Android%20·%20iOS%20·%20Web-2563EB)
![Tauri 2](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-2024-CE422B?logo=rust&logoColor=white)
![React 19](https://img.shields.io/badge/React-19-149ECA?logo=react&logoColor=white)
![Status](https://img.shields.io/badge/status-in%20development-F59E0B)

**[Open the website](https://huraira-younas.github.io/one_drop/)** · [Download](https://github.com/huraira-younas/one_drop/releases/latest)

[Install](#install) · [Features](#features) · [Screenshots](#screenshots) · [How it works](#how-it-works) · [Build from source](#build-from-source) · [Releasing](#releasing) · [CLI](#command-line) · [Roadmap](#roadmap)

</div>

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/nearby-dark.png">
  <img alt="One Drop on macOS: nearby devices on a radar, two of them picked to get the same files, with a send panel and live transfers" src="docs/images/nearby-light.png">
</picture>

## Install

Download the file for your device from the [latest release](https://github.com/huraira-younas/one_drop/releases/latest).

| Device | Download | First start |
|---|---|---|
| Mac (Apple silicon and Intel) | `OneDrop-…-macos-universal.dmg` | Open the `.dmg` and drag **One Drop** onto **Applications**. One Drop is not notarized by Apple yet, so the first time you open it macOS says *"One Drop" Not Opened*. Click **Done**, open **System Settings → Privacy & Security**, scroll down to *"One Drop" was blocked*, click **Open Anyway** and confirm with your password or Touch ID. You do this only once. |
| Windows | `OneDrop-…-windows-x64-setup.exe` (or the `.msi`) | The installer is not code-signed yet. If SmartScreen says *Windows protected your PC*, click **More info → Run anyway**. |
| Linux | `.AppImage`, `.deb` or `.rpm` | AppImage: `chmod +x OneDrop-*.AppImage`, then run it. Debian or Ubuntu: `sudo apt install ./OneDrop-*.deb`. |
| Android | `OneDrop-…-universal.apk` | Open it on the phone and allow your browser or file manager to install apps when Android asks. |
| iPhone | `OneDrop-…-unsigned.ipa` | Not signed: AltStore or Sideloadly can sign and install it with your own Apple ID. |
| Any browser | – | [Open the website](https://huraira-younas.github.io/one_drop/), nothing to install. |

Desktop apps check for updates and install signed ones themselves. Each release page lists the same steps.

## Features

- **Finds devices on its own.** Open the app and nearby devices appear on the radar. No pairing codes to type and no setup. You can also scan another device's QR code with your phone, in One Drop or with the phone's own camera app (it opens One Drop through an `onedrop://` link), or connect by IP address.
- **A radar that stays current.** The radar keeps pulsing while it looks for more devices, and a device that leaves (closed, or off the Wi‑Fi) drops off it within about 20 seconds. On Android, the back button closes a dialog, then returns to Nearby, then leaves the app; left that way, the phone stops showing on other devices until it is opened again, unless files are still moving.
- **Any file, any size.** Send one file, many files or a whole folder with its structure. Files are streamed, so even very large ones keep memory use low.
- **Text and links too.** Send a note or a link, and copy it on the other side with one tap.
- **Several devices at once.** Pick more than one device (tap them under **Send to**, or Shift/⌘‑click them on the radar) and the same files or text go to each, side by side. Apps and browsers can be mixed.
- **Private.** Every transfer is encrypted with TLS 1.3 over QUIC, and each device is identified by its certificate fingerprint. The first time you send to a device, you check that both screens show the same 6‑digit code before anything leaves, so you know you reached the right device.
- **You stay in control.** Nothing is saved until the receiver taps Accept. Mark a device as trusted to accept from it automatically.
- **Verified and resumable.** Every chunk is checked with a BLAKE3 hash. If the connection drops, the transfer picks up where it stopped.
- **Works offline.** Everything stays on your local network. No internet connection is needed.
- **Clear progress.** Live speed and time left, pause, resume and cancel, plus a history of everything you sent and received.
- **Quick Drop from the menu bar.** On a Mac, click the One Drop icon in the menu bar; on Windows, click the tray icon. A small panel opens with the nearby devices: drop files on one and they go at once, without opening the main window. Click a device to choose files, or the bubble next to it to send text. New requests can be accepted there too. The panel stays open while you drag files from Finder or Explorer, and closes with Escape, another click on the icon, or when you move away after a drop. Right-click the icon for its menu; on Linux, choose **Quick Drop** from that menu.
- **Keeps going in the background.** Closing the window leaves One Drop in the menu bar or system tray, so it can still receive, and it tells you with a notification when something arrives. Computers stay awake while files move, Android keeps a transfer going when you switch apps, and an iPhone gets about 30 more seconds to finish.
- **Or just open a web page.** On a device without the app, open the [One Drop website](https://huraira-younas.github.io/one_drop/). Browsers on the same Wi‑Fi find each other and the app on their own, or connect with a short code from anywhere. Files go directly between the devices.
- **Share from other apps.** On Android, pick One Drop in any app's Share menu, then pick the device. On a Mac, use **Open With → One Drop** in Finder or drop files on the Dock icon. On Windows, right-click files or folders and choose **Send with One Drop**. Starting the app with files or folders as arguments does the same on any computer.
- **Light and dark.** Follows your system theme, with layouts made for desktop and phone. On computers the app uses the system's own font and controls, and Quick Drop sits on the system's frosted glass (Liquid Glass on macOS 26, acrylic on Windows). Screens and dialogs move with spring motion, and everything stays still if your system asks for reduced motion.
- **Updates itself.** On desktop the app tells you when a new version is out and installs it with one click. The update must be signed with the project's key, so no one else can push one.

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

<p align="center"><sub>Screens from the browser preview (<code>npm run web</code>, then <code>?mock</code>), which runs the real interface on sample data.</sub></p>

## Platforms

| Platform | Status | Notes |
|---|---|---|
| macOS | ✅ Works | Tested on Apple silicon. |
| Android | ✅ Works | Tested on the emulator (API 36). |
| iOS | ✅ Works | Tested in the simulator (iOS 27). |
| Windows | 🧪 Builds | Built and packaged by the release workflow; not yet tested on a PC. |
| Linux | 🧪 Builds | Built and packaged by the release workflow (AppImage, .deb, .rpm); not yet tested on a PC. |
| Web | ✅ Works | [huraira-younas.github.io/one_drop](https://huraira-younas.github.io/one_drop/), to other browsers and to the app. Tested in Chrome. |

### Known limitations

- **Phones** cannot choose a folder to send or change the save folder. On iOS, open received files from the Files app.
- **Android to apps and browsers at once:** files picked on Android go to the apps you picked; send them to browsers on their own (Android hands out open files, not paths, so they cannot be read twice).
- **QR scanning on Android** uses Google Play services. Phones without them can connect by address.
- **Files from cloud apps on Android** (Drive, for example) that are not saved on the phone cannot be sent. Save them on the phone first.
- **Real iPhones:** the iPhone app finds devices through the system's Bonjour service, which needs no special permission from Apple beyond Local Network access. It was tested against the other apps' mDNS on a Mac (set `ONEDROP_BONJOUR=1` to use it there too), but not yet on a real iPhone. Connecting by address or code works either way.
- **The website** needs internet access to find devices; the files themselves go directly. Browser transfers do not resume after a dropped connection, and a browser can only send files picked or dropped on the page. See [the website's limits](docs/WEBSITE.md#limits).
- **Background transfers on iPhone:** iOS gives a transfer about 30 seconds after you leave One Drop. A longer one pauses and picks up where it stopped when you open the app again. Android keeps going with a notification while you use other apps, but only for transfers that start while One Drop is on screen (Android does not let apps start this from the background), and Android 15 and later limit how long it runs each day.

## How it works

```mermaid
sequenceDiagram
    autonumber
    participant S as Sender
    participant R as Receiver
    R-->>S: mDNS: _onedrop._udp (name, id, fingerprint, port)
    S->>R: QUIC + TLS 1.3, both certificates pinned by fingerprint
    S->>R: Hello and a commitment to a random nonce
    R->>S: Hello and its own random nonce
    S->>R: Reveal the nonce
    Note over S,R: Both screens show the same 6-digit code.<br/>First time: the sender's user checks it
    S->>R: Offer (names, sizes, chunk size)
    R->>S: Accept (and the chunks it already has, for resume)
    loop On parallel data streams
        S->>R: Chunk + BLAKE3 hash
        R->>R: Check hash, write at its offset
    end
    S->>R: FileDone (root hash)
    R->>R: Match root hash, fsync, rename to the real name
    R->>S: FileResult, then TransferDone
```

- **Discovery:** each device announces itself over mDNS as `_onedrop._udp`. The record carries its id, name, kind and certificate fingerprint. A LAN beacon on UDP port `47821` runs beside it for networks that block mDNS: devices ask "who is here?" by broadcast and by a sweep of the local /24, and visible devices answer with the same details.
- **Connection:** QUIC on UDP port `47820`. If that port is busy, the app picks a free one and announces it.
- **Integrity:** the receiver writes into `<save folder>/.onedrop-partial/` and checks every chunk. A file gets its real name only after its whole-file hash matches, so a half-written file never shows up as finished.
- **Resume:** a small journal next to each partial file records the chunks that arrived. When the sender tries again, only the missing chunks travel.
- **Speed:** on one Mac over loopback, a 1 GB file moves at about 150 MB/s with flat memory use.

### Security

- **Verification code.** Both devices add a random nonce to every connection, and the sender commits to its nonce before it sees the other one. A device in the middle therefore cannot make the two codes match; they would match only by a one-in-a-million chance. The first time you send to a device, the app asks you to compare the codes, and nothing (not even file names) leaves before you say they match. The receiving screen shows the code while the sender checks.
- **Trust.** A trusted device is remembered by its certificate, not its name. The Accept dialog shows *New device* and the start of the fingerprint, and warns when a new device uses the name of one you trust.
- **Nothing overwritten.** Each received folder goes into a new folder (`Photos (1)` if `Photos` exists) and a file never replaces another, so a sender cannot add files to your folders. The save folder cannot be your home folder, a system folder or a settings folder such as `Library`, `AppData` or `.ssh`.
- **Marked as downloaded.** Received files carry the system's download mark (quarantine on macOS, Mark of the Web on Windows), so Gatekeeper or SmartScreen checks them before they run. **Open** shows apps, scripts and other files that can run code in their folder instead of starting them.
- **Limits for strangers.** The receiver caps connections, waiting offers, names, offer sizes and timeouts, so a device on the same Wi‑Fi cannot freeze or fill it up. Trusted devices are not held back by these limits. Partial files nobody resumes are deleted after 7 days.
- **Sharing on Android.** One Drop accepts files that other apps share with it, but never a link into its own storage, so an app cannot use a share to send away this phone's identity key or history. What is about to be sent is listed by name before you pick a device.
- **Only what you chose is sent.** The app's window can send only files and folders you picked, dropped on it or shared with One Drop; Rust keeps that list, so a bug in the window cannot read or send other files. A web page can start One Drop with an `onedrop:` link, but never with a file: links do not turn into paths, and nothing shared from outside is sent until you pick the devices.
- **QR codes.** A code scanned in One Drop counts as checking the device, so it is only accepted when it points to an address on the local network. An `onedrop://` link opened by the system (from the camera app, but also any web page or app can open one) only adds the device: its code is still compared before the first send.
- **Signed updates.** The desktop app installs only updates signed with the project's update key, and the signature names the version, so an old release cannot be passed off as new. The update check only asks GitHub which version is newest; it can be turned off in Settings.

### Website

The website runs the same interface with a browser engine (`apps/client/src/web/`). Pages and apps on the same network share a room named after the network's public address; a short code (`K7P2-9XQM`, or its QR code) joins another device's room from anywhere. Room messages travel through public Nostr relays, encrypted with a key derived from the room name, and set up a WebRTC connection; the files then go directly between the devices. The app runs this engine in its web view too, so browsers reach it; Rust saves what arrives. Each side signs both WebRTC fingerprints with its device key, and the first send shows the same 6-digit code on both screens. Details: [docs/WEBSITE.md](docs/WEBSITE.md).

### Architecture

```mermaid
flowchart TB
    UI["React UI<br/>desktop, phone, website"] -- Tauri IPC --> APP["Tauri app<br/>engine, settings, history"]
    UI -- "in the browser and the app" --> WEB["Browser engine<br/>Nostr relays + WebRTC"]
    APP --> CORE["onedrop-core<br/>identity, mDNS, QUIC,<br/>send and receive, resume"]
    CLI["onedrop CLI"] --> CORE
    CORE --> PROTO["onedrop-proto<br/>messages, framing,<br/>chunks, paths"]
```

One Rust engine and one React interface run on every platform. On the website, and next to Rust in the app, a TypeScript engine talks to browsers over WebRTC.

More detail: [Architecture](docs/ARCHITECTURE.md) · [Protocol](docs/PROTOCOL.md) · [Website](docs/WEBSITE.md)

### Where files are saved

| Platform | Folder |
|---|---|
| macOS | `~/Downloads/One Drop` (you can change it in Settings) |
| iOS | The app's `Documents` folder, shown in the Files app |
| Android | `Download/One Drop` on Android 11 and later, where other apps with access to your files can see them; on older versions, `Android/data/com.onedrop.client/files/Download` |

## Build from source

Ready-made apps for every platform are published on the [Releases page](https://github.com/huraira-younas/one_drop/releases) for each version tag (see [Releasing](#releasing)). To build them yourself:

### Requirements

| For | You need |
|---|---|
| Everything | [Rust](https://rustup.rs) (the pinned toolchain and mobile targets install themselves) and Node.js 22.12+ with npm |
| macOS and iOS | Xcode. The first `tauri ios` run may also install `xcodegen` and `libimobiledevice` with Homebrew. |
| Android | Android Studio with the Android SDK and NDK. JDK 17 or 21 (Android Studio's own JDK works). |

```bash
git clone git@github.com:huraira-younas/one_drop.git
cd one_drop
npm install
```

### Run

```bash
npm run dev                  # desktop app; it reloads when the UI changes
npm run dev android          # on a running Android emulator or a phone over USB
npm run dev ios "iPhone 17"  # in the iOS Simulator
npm run web                  # the website, at http://localhost:1420 (add ?mock for sample data)
```

On the website, add `?as=a` and `?as=b` to try two devices in one browser. With `?mock`, add `?phone` for the phone layout or `?blocked` for the Local Network warning.

### Build

```bash
npm run build                # desktop app for this computer (.dmg, .msi/.exe, .AppImage/.deb/.rpm)
npm run build mac universal  # macOS app for both Apple silicon and Intel Macs
npm run build apk            # Android APK for arm64 phones
npm run build apk universal  # one APK for every CPU type: arm64, armv7, x86_64
npm run build apk split      # one APK per CPU type
npm run build aab            # Android App Bundle for Google Play
npm run build ipa            # iPhone app, signed with your Apple Development certificate
npm run build ipa unsigned   # unsigned .ipa, for AltStore or Sideloadly to sign with your Apple ID
npm run build ios-sim        # app for the iOS Simulator
```

Finished files land in `dist/`, for example `dist/OneDrop-0.1.0-arm64.apk`. Builds are release builds; add `debug` for a debug build. The words also work as flags (`npm run build -- apk --split --release`), and any other flag goes on to the Tauri CLI. `npm run build help` lists everything.

The script finds the Android SDK, NDK and JDK by itself. Set `ANDROID_HOME`, `NDK_HOME` or `JAVA_HOME` to use others.

**Android signing.** Without a key of your own, release APKs are signed with the Android debug key, which is fine for installing on your own phones. For Google Play, create a key and put its details in `apps/client/src-tauri/gen/android/keystore.properties` (git ignores it):

```properties
storeFile=/path/to/upload-key.jks
storePassword=...
keyAlias=upload
keyPassword=...
```

**iPhone signing.** `npm run build ipa` reads your team from the Apple Development certificate in your keychain, or from `APPLE_DEVELOPMENT_TEAM`. Xcode must also be signed in to that Apple account (Settings → Accounts), so it can make the provisioning profile. The `.ipa` installs on iPhones registered to that team. For TestFlight or the App Store, run `npm run build -- ipa --export-method app-store-connect`.

Install the simulator app with `xcrun simctl install booted dist/OneDrop-0.1.0-simulator.app`.

### Checks

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm run check    # TypeScript
```

A bad network: `scripts/chaos.sh` sends between two CLI copies over a loopback with 5% packet loss, delay and reordering (Linux `tc netem`, needs sudo), breaks a transfer and resumes it, and sends a folder of many small files, checking every byte. `NETEM=0 scripts/chaos.sh` runs the same checks on any system without the bad network. The CI workflow (`.github/workflows/ci.yml`) runs lint and tests on Linux and Windows and this script on every push.

## Releasing

Push a version tag, and GitHub Actions does the rest:

```bash
git tag v0.5.2
git push origin v0.5.2
```

The [release workflow](.github/workflows/release.yml) runs the tests first (TypeScript check, `cargo clippy`, `cargo test`). When they pass it builds every app side by side and publishes them as a GitHub release named after the tag. The version inside the apps comes from the tag, so `tauri.conf.json` does not need a bump. A tag with a dash, such as `v0.5.2-beta.1`, becomes a pre-release.

| Platform | Built on | Files |
|---|---|---|
| macOS | macOS (Apple silicon) | `OneDrop-0.5.2-macos-universal.dmg`, for Apple silicon and Intel |
| Windows | Windows | `OneDrop-0.5.2-windows-x64.msi` and `OneDrop-0.5.2-windows-x64-setup.exe` |
| Linux | Ubuntu 22.04 | `.AppImage`, `.deb` and `.rpm` |
| Android | Ubuntu | `OneDrop-0.5.2-universal.apk`, for every Android CPU type |
| iOS | macOS | `OneDrop-0.5.2.ipa`, or `OneDrop-0.5.2-unsigned.ipa` without signing secrets |

To try the pipeline without publishing, open **Actions → Release → Run workflow**. The files are attached to the run.

### Signing secrets

Every secret is optional. Without them the release still builds, with the drawbacks in the last column. Add them under **Settings → Secrets and variables → Actions**. The workflow hands each secret only to the build step that needs it and deletes the decoded Android key when that step ends. Files go in as base64 text, for example `base64 -i upload-key.jks | pbcopy`.

| Secrets | What they do | Without them |
|---|---|---|
| `ANDROID_KEYSTORE` (the `.jks` file), `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD` | Sign the APK with your own key, so each release installs over the last one | A new throwaway key each release: people must uninstall before they update |
| `APPLE_CERTIFICATE` (Developer ID `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD` (app-specific password), `APPLE_TEAM_ID` | Sign and notarize the macOS app | Signed ad hoc: people allow it once under System Settings → Privacy & Security |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Sign the desktop update packages and publish `latest.json`, so installed apps can update themselves | Installed apps do not see the release; people download it by hand |
| `IOS_CERTIFICATE` (`.p12`), `IOS_CERTIFICATE_PASSWORD`, `IOS_MOBILE_PROVISION` (`.mobileprovision`), `APPLE_DEVELOPMENT_TEAM` | Sign the `.ipa`. The repository variable `IOS_EXPORT_METHOD` picks the export: `app-store-connect` (default, for TestFlight) or `release-testing` (ad hoc). An ad hoc `.ipa` lists the registered iPhones' device IDs, and releases are public, so use it only if that is fine | An unsigned `.ipa`, which AltStore or Sideloadly can sign with your own Apple ID |

Make an Android key once and keep it safe; a lost key means people must reinstall:

```bash
keytool -genkeypair -v -keystore upload-key.jks -alias upload -keyalg RSA -keysize 2048 -validity 10000
```

Make the update key once. Its public half goes into `plugins.updater.pubkey` in `apps/client/src-tauri/tauri.conf.json`; the private half goes into `TAURI_SIGNING_PRIVATE_KEY`, and its password, if you gave it one, into `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Keep a backup of the key file: a lost key means installed apps can no longer update themselves:

```bash
npx tauri signer generate -w ~/.tauri/onedrop-updater.key
```

Each release then carries the signed packages (`.app.tar.gz`, `-setup.exe`, `.msi`, `.AppImage`, `.deb`, `.rpm`, each with a `.sig`) and a `latest.json` that lists them. The apps read `releases/latest/download/latest.json`, so pre-releases are never offered as updates. A `.deb` or `.rpm` install updates through the system installer, which asks for the admin password.

Windows builds are not code-signed yet, so SmartScreen may ask people to choose **More info → Run anyway**.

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
- If neither mDNS nor the beacon gets through on your network, pass the address and fingerprint: `--to 192.168.1.8:47820 --fp <fingerprint>`. `onedrop id` prints the fingerprint.
- The first time, `send` shows the verification code and asks whether the receiver shows the same one; nothing is sent before you answer yes. `--fp` (a fingerprint you checked another way) or `--yes` skips the question.
- If a transfer breaks, run the same command again. Data that already arrived is not sent again.

## Permissions and troubleshooting

- **macOS** asks for Local Network access the first time. If it is off, the app shows a banner with a button that opens System Settings.
- **iOS** asks for Local Network access the first time.
- **Android** asks to show notifications the first time files move; the notification is what lets a transfer go on while you use other apps. Scanning a QR code asks for the camera.
- **Quitting on a computer:** closing the window keeps One Drop running so it can receive. Quit from the menu bar or tray icon (or with ⌘Q on a Mac). Opening One Drop again brings the running window back, and a request from a new device brings it back by itself. A left click on the icon opens Quick Drop; a right click shows the menu (**Quick Drop**, **Open One Drop**, **Quit**). On Linux the tray icon needs `libayatana-appindicator3` (GNOME also needs the AppIndicator extension); without the library, closing the window quits.
- **Firewalls** may ask to allow One Drop, or UDP ports `47820` (transfers) and `47821` (finding devices).
- **Windows Explorer menu:** One Drop adds **Send with One Drop** for the current user each time it starts. The `setup.exe` uninstaller removes it; after uninstalling the `.msi`, remove `HKEY_CURRENT_USER\Software\Classes\*\shell\OneDrop` and `...\Directory\shell\OneDrop` with Registry Editor if the entry stays.
- **A device does not appear?** Both devices must be on the same network, and some guest or public Wi‑Fi networks block devices from seeing each other. One Drop also looks by broadcast and by asking every address of the local /24, so it can take up to 10 seconds on networks that block mDNS. If it still does not show, try **Connect by address** or a phone hotspot.
- **Android emulator:** the emulator sits behind its own NAT. To send to it from the Mac, forward a port and turn off the emulator's Wi‑Fi so replies take the forwarded path:

  ```bash
  adb emu redir add udp:47822:47820
  ```

  ```bash
  adb shell svc wifi disable
  ```

  Then send to `127.0.0.1:47822`. Afterwards, run `adb shell svc wifi enable` and `adb emu redir del udp:47822`.
- **iOS simulator** shares the Mac's network, so you can send to `127.0.0.1:<app port>` directly.

## Project structure

```
apps/client/            React + TypeScript interface, shared by desktop, phone and the website
  src/                  screens, dialogs, styles, and the sample-data engine for the preview
  src/web/              the browser engine: relays, rooms, WebRTC, transfers
  src/panel/            Quick Drop, the menu bar and tray panel (panel.html)
  src-tauri/            Tauri 2 app in Rust: engine, commands, settings, history
    gen/android/        Android project (Gradle)
    gen/apple/          iOS project (Xcode)
crates/
  onedrop-proto/        wire protocol: messages, framing, chunk and resume logic (no I/O, WebAssembly-ready)
  onedrop-core/         engine: identity, QUIC with pinned TLS, mDNS and the LAN beacon, send and receive, resume
  onedrop-cli/          the onedrop command: id, list, receive, send
assets/brand/           app and tray icons (SVG)
docs/                   architecture, protocol and README images
scripts/app.mjs         the npm run dev / npm run build commands
scripts/chaos.sh        transfers over a lossy network (packet loss, delay, resume)
.github/workflows/      checks on every push (ci.yml), the release pipeline (release.yml) and the website (pages.yml)
dist/                   finished builds (not in git)
```

## Roadmap

- [x] **Phase 0: core engine and CLI.** Discovery, encrypted QUIC transfers, chunk hashing and resume.
- [ ] **Phase 1: apps.** Done: macOS, Android and iOS apps with sending, receiving, progress and history; sending files picked on Android; QR connect on phones; menu bar and tray icon, notifications and keep-awake on computers; Android background transfers and sharing from other apps; iPhone discovery through Bonjour and a short background task; `onedrop://` links from the camera app. Next: testing on real iPhones, Windows and Linux.
- [x] **Phase 2: website.** Browser to browser and browser to app over WebRTC, found through public Nostr relays, hosted on GitHub Pages.
- [ ] **Phase 3: hardening.** Done: Android signing, signed desktop auto-update, a LAN beacon beside mDNS, and network chaos tests in CI. Next: Apple and Windows signing, store releases, TCP fallback.
- [ ] **Phase 4: system integration.** Done: several receivers at once, the Windows Explorer menu, Open With and the Dock on a Mac. Next: an iPhone share extension, clipboard sync.

The full plan is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#10-roadmap).
