# One Drop Protocol — v2

This document describes how two One Drop devices find each other, connect and send files.
The code lives in `crates/onedrop-proto`: types, encoding and pure logic only, with no network or disk I/O. That is why the same crate can also run in the browser through WASM.

> **Rule:** never change the **order** of fields or variants in any enum or struct that goes over the wire. Add new variants only at the end. In postcard encoding, a variant's number is its identity.

---

## 1. Constants

| Name | Value |
|---|---|
| Protocol version | `2` (v1 had a verification code an attacker could steer) |
| QUIC ALPN | `onedrop/1` |
| QUIC port (UDP) | `47820` (if busy, any free port; discovery carries the real port) |
| mDNS service | `_onedrop._udp.local.` |
| LAN beacon (UDP) | port `47821`, broadcast and unicast (IPv4) |
| Default chunk size | 4 MiB (`1 << 22`) |
| Allowed chunk size | 64 KiB to 16 MiB, a power of two |
| Max control frame | 16 MiB (so a folder with thousands of files fits in one `Offer`) |
| Max `Hello` / pairing frame | 4 KiB |
| Max entries in one offer | 100,000 |
| Max chunks in one offer | 2,097,152 (`1 << 21`); senders pick a larger chunk size to stay under it |
| Max inline text | 256 KiB (longer text is sent as a `.txt` file) |

---

## 2. Identity

- On first launch, the app creates an **ECDSA P‑256** key pair and a self-signed X.509 certificate and saves them to disk.
- `fingerprint = SHA-256(DER of the certificate's SubjectPublicKeyInfo)`: 32 bytes.
- `device_id = fingerprint[0..16]`: 16 bytes, written as lowercase hex.
- If the certificate is regenerated (for example after it expires), the key stays the same, so `device_id` does not change.

### Verification code (SAS)

On the first pairing, both screens show a 6-digit code. If the user checks that both match, a man-in-the-middle is not possible.

The code is new for every connection. Both sides add a random 32-byte nonce, and the sender commits to its nonce before it sees the receiver's (see §6). Neither side can choose its nonce after seeing the other's, so an attacker who relays between two devices gets two independent random codes. They match with a chance of one in a million, and a mismatch shows on screen.

```
commit = BLAKE3("onedrop/sas-commit/v2" || sender_nonce)
a, b   = the two fingerprints, smaller first (byte-wise sort)
ekm    = TLS exporter, label "EXPORTER-onedrop-sas", empty context, 32 bytes
h      = BLAKE3("onedrop/sas/v2" || a || b || sender_nonce || receiver_nonce || ekm)
code   = u64_be(h[0..8]) % 1_000_000   → 6 digits, zero-padded, "123 456"
```

---

## 3. Discovery

### 3.1 mDNS / DNS-SD

- Service type `_onedrop._udp.local.`, instance name = the device name.
- TXT record:

| Key | Meaning | Example |
|---|---|---|
| `v` | protocol version; devices on other versions are still listed, and connecting explains which side to update | `2` |
| `id` | device_id (hex) | `9f2c…` |
| `n` | device name | `Blue Fox` |
| `t` | device kind | `desktop` / `mobile` / `web` / `cli` |
| `os` | OS | `macos` / `windows` / `linux` / `android` / `ios` |
| `fp` | fingerprint (hex, 64 chars) | `ab12…` |

The port comes from the SRV record.

### 3.2 LAN beacon

For networks where mDNS does not get through (access points that drop multicast, PCs whose mDNS stack is blocked). Code: `crates/onedrop-core/src/beacon.rs`.

Every packet is `"ODRP" (4-byte magic) | version: u8 = 2 | postcard(Beacon)`:

```
enum Beacon {
    Query,              // "who is here?", padded with zeros to 512 bytes
    Here(Announce),     // the answer, sent back to the asker only
    Bye(DeviceId),      // "I am leaving", sent to recent askers
}

Announce {
    device: DeviceInfo,
    port: u16,             // QUIC port
    fingerprint: [u8; 32],
    trusted_only: bool,    // same meaning as the mDNS `vis` key
}
```

- **Answering:** a visible device listens on UDP port `47821` and answers each query with `Here`. A hidden device does not answer. It answers only queries that are at least 512 bytes long (an answer is always shorter, so nobody can use it to make traffic larger), only askers on one of its own IPv4 networks (or itself), at most 4 answers a second to each asker (bursts of 8) and 50 a second in all. When it hides or quits, it sends `Bye` to whoever asked in the last 30 s.
- **Asking:** a browsing device sends `Query` from a port of its own:
  - every 5 s by broadcast on each of its private IPv4 networks that are up (up to 4, the one with the default route first, so adapters for VMs or WSL do not crowd out the Wi‑Fi; not on iPhones, where broadcast needs Apple's multicast entitlement) and by unicast to port `47821` of every address the devices it found answered from,
  - at start, after 10 s, then every 60 s by unicast to every other address of its /24 (of its own network if that is smaller), for networks that drop broadcast too.
- **Using answers:** only answers from port `47821` of an address on one of the asker's own networks count. The device's address is where the answer came from, with the announced port. `device.id` must match the fingerprint, and once a device is known, an answer for it with another fingerprint is ignored (the id is made from the fingerprint, so it never changes). A device can answer from several addresses (two networks); each address is dropped on its own after 16 s without an answer from it, a `Bye` removes only the address it came from, and the device is removed when it has none left. So a forged answer can add a wrong address, but cannot remove the right one. Devices found by mDNS and by the beacon are merged by id; a device is removed only when neither sees it. If mDNS cannot start, the beacon still runs, and the other way round.

### 3.3 Manual fallback

When neither mDNS nor the beacon gets through, connect by address (`ip:port` plus the fingerprint), or scan the QR code below.

### 3.4 QR code

The app shows a QR code that holds:

```
onedrop://<ip>:<port>?fp=<hex fingerprint>
```

The same link can be pasted into "Connect by address". The `fp` from the link is pinned, so connecting this way is as safe as comparing the SAS code. *Phones cannot open this link from the camera yet.*

---

## 4. Connection (QUIC)

- The sender is the **client**; the receiver is the **server**.
- TLS 1.3, ALPN `onedrop/1`. **Both sides present a certificate** (mutual TLS), so the receiver knows who is sending.
- The verifier does not use certificate authorities. It computes the peer certificate's fingerprint and matches it against the fingerprint from discovery, the QR link or the trusted list (pinning).
- Transport tuning:
  - idle timeout 30 s, keep-alive 5 s
  - stream receive window 16 MiB
  - Until the receiver accepts an offer: connection receive window 2 MiB, one bidi stream, no uni streams. After it accepts: 64 MiB and 16 uni streams.
- Limits on the receiver, so a stranger on the network cannot exhaust memory:
  - a new address must first answer a QUIC retry, so a forged source address cannot hold a connection slot
  - at most 64 TLS handshakes at once, and 8 from one address, each within 5 s; more are refused
  - after the handshake, at most 24 connections from untrusted devices, and 6 from one address; more are closed as busy. Trusted devices do not count.
  - 10 s to finish `Hello` and pairing, then 135 s to deliver the `Offer` (the sender's user may be comparing the code, see §6)
  - at most 4 offers from untrusted devices waiting for the user, and 2 from one device; more are declined as `Busy`. Trusted devices skip these limits.
  - offers up to 1 MiB are read freely; larger ones from untrusted devices share a 64 MiB budget, and one that does not fit is refused at once
  - an offer whose sender leaves before the user answers is withdrawn from the screen

### 4.1 Framing

Every frame: a `u32` big-endian length, then that many bytes of postcard payload.

### 4.2 Streams

| Stream | Opened by | First byte | Content |
|---|---|---|---|
| Control | client (first bidi stream) | none | `Control` frames in both directions |
| Data | client (uni streams, 4 at the start) | `0x01` | a `ChunkHeader` frame + raw chunk bytes, repeated |

---

## 5. Control messages

```rust
enum Control {
    Hello(Hello),             // 0  both sides, first
    Offer(Offer),             // 1  sender → receiver
    Accept(Accept),           // 2  receiver → sender
    Decline(Decline),         // 3  receiver → sender
    Pause(TransferId),        // 4  both sides
    Resume(TransferId),       // 5  both sides
    Cancel(Cancel),           // 6  both sides
    ChunkNack(ChunkNack),     // 7  receiver → sender: the chunk was bad, send it again
    FileDone(FileDone),       // 8  sender → receiver: every chunk of the file was sent
    FileResult(FileResult),   // 9  receiver → sender: whether the file verified
    TransferDone(TransferId), // 10 receiver → sender: everything is saved
    Error(ErrorMsg),          // 11
    PairCommit([u8; 32]),     // 12 sender → receiver: commitment to the sender's nonce
    PairNonce([u8; 32]),      // 13 receiver → sender: the receiver's nonce
    PairReveal([u8; 32]),     // 14 sender → receiver: the sender's nonce
}
```

The real structs are in `crates/onedrop-proto/src/messages.rs`. Key fields:

- **Hello:** `protocol_version`, `DeviceInfo { id, name, kind, os, app_version }`. On a version mismatch, send `Error(IncompatibleVersion)` and close the connection. `id` must equal the certificate's device id. The receiver cuts `name` to 64 characters and `app_version` to 32, and removes control and invisible formatting characters.
- **Offer:** `transfer_id` (16 random bytes) and a payload:
  - `Text { text }`, or
  - `Files { entries, total_bytes }`. Each `OfferEntry` has `file_id: u32`, `rel_path` (always `/`-separated), `kind` (File/Dir), `size`, `modified_unix_ms`, `mime`, `chunk_size`.
- **Accept:** the list of files wanted, each at most once. Each comes with `have: Vec<ChunkRange>`, the chunks the receiver already holds (resume), sorted and not overlapping. Files missing from the list are skipped.
- **ChunkHeader** (on data streams): `transfer_id`, `file_id`, `index: u64`, `len: u32`, `hash: [u8; 32]` (the chunk's BLAKE3).

---

## 6. Transfer flow

```
Sender (client)                               Receiver (server)
   │  QUIC connect (ALPN onedrop/1, mTLS, fingerprint pin)
   │  open the control stream
   │── Hello, PairCommit ─────────────────────────►│
   │◄─────────────────────────── Hello, PairNonce │  only after it has the commitment
   │── PairReveal ────────────────────────────────►│  must match the commitment
   │     both sides now show the same 6-digit code │
   │  first time to this device: the sender's user │
   │  checks the code; nothing is sent until then  │
   │── Offer ─────────────────────────────────────►│  UI: Accept / Decline
   │◄────────────────────────── Accept{have ranges}│
   │══ data streams: ChunkHeader + bytes ═════════►│  hash check → pwrite → journal
   │◄──────────────────────── ChunkNack (if bad)   │
   │── FileDone{root} ────────────────────────────►│  root match → fsync → rename
   │◄────────────────────────────── FileResult{ok}│
   │◄──────────────────────────────── TransferDone│
   │  close the connection
```

For **text**: `Offer(Text)` → `Accept` (empty list) → `TransferDone`.

**Checking the code.** The receiver shows the code from the moment the connection is up. Before sending to a device for the first time, the sender's app shows its code and asks "Same code?", and the `Offer` leaves only after a yes. Then neither the file names nor the content reach a device that is not the one the user meant. Devices checked this way, or trusted, or reached with a fingerprint from a QR link or typed in, are not asked again. The command line asks unless it gets `--fp` or `--yes`.

### 6.1 Chunks

- `chunk_count = ceil(size / chunk_size)`. An empty file (size 0) has 0 chunks.
- Chunk `i` starts at offset `i * chunk_size`; the last chunk may be shorter.
- The sender puts every missing chunk in one queue. Each data stream takes the next chunk from the queue. This way small files flow one after another on the same stream, with no per-file handshake.
- The receiver accepts chunks in any order and writes each one straight at its offset.

### 6.2 Integrity

1. **Every chunk:** the receiver computes the BLAKE3 of the bytes and compares it with the header's `hash`. On a mismatch, the chunk is discarded and a `ChunkNack` is sent.
2. **The whole file:** `root = BLAKE3("onedrop/root/v1" || hash_0 || hash_1 || … || hash_{n-1})`.
   - The receiver builds it from the chunk hashes saved in its journal.
   - The sender already has the hashes of the chunks it sent. For chunks skipped on resume, it re-reads them from disk and hashes them. The local disk is much faster than the network, and this proves the source file did not change in between.
   - If the root does not match, `FileResult{ok: false}` is sent. The receiver deletes the partial file, and the file is sent again from the start.

### 6.3 Resume

- The receiver computes a **resume key** for each file:
  ```
  resume_key = BLAKE3("onedrop/resume/v1" || peer_device_id || u64_le(len(rel_path)) || rel_path
                     || u64_le(size) || modified || u32_le(chunk_size))[0..16]

  modified = 0x00 (unknown)  or  0x01 || i64_le(modified_unix_ms)
  ```
  `peer_device_id` is authenticated by TLS, so no other device can add data to someone else's partial file.
- The partial file is written to `<save folder>/.onedrop-partial/<resume_key hex>.part`, with a sidecar journal `<resume_key hex>.journal`:
  ```
  header (32 bytes):  "ODJ1" | resume_key [16] | u64_le(size) | u32_le(chunk_size)
  record (40 bytes):  u64_le(chunk index) | chunk BLAKE3 [32]     (one appended record per stored chunk)
  ```
- A record is appended **after** the chunk's bytes are written to disk, without fsync. On resume, the receiver re-reads and re-hashes every claimed chunk and keeps only those that match. So even after a crash, bad data is never treated as "complete".
- On a new `Offer`, if the resume key is found in a journal, the completed ranges go into `Accept.have`.
- Partial files nobody resumed for 7 days are deleted.
- On the wire, the bitmap is sent as a list of `ChunkRange { start, end }` (end exclusive) to keep it compact.

---

## 7. File names (always checked on the receiver)

Never trust `rel_path`. Every component goes through these rules:
- Reject empty components, `.` and `..`.
- Reject absolute paths and drive letters (`/x`, `C:`). `\` is also treated as a separator.
- Reject control characters (`0x00–0x1F`, `0x7F` and so on).
- Replace characters that are invalid on Windows, `< > : " | ? *`, with `_`.
- Strip trailing `.` and spaces.
- Normalize to Unicode NFC and drop invisible formatting characters, such as the bidi override that shows `Invoice‮fdp.exe` as `Invoiceexe.pdf`.
- Prefix Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1–9`, `LPT1–9`, also `COM¹²³`/`LPT¹²³` and with an extension) with `_`.
- At most 255 bytes per component and 64 components per path.
- Senders give every entry its own path: top-level items with the same name (two `notes.txt` from different folders) go as `notes (1).txt`, and so on. Receivers still accept an offer that repeats a path (version 0.1.0 senders did) or has paths that differ only in case (`a.txt`, `A.txt`): a later entry whose name is taken is saved with a number, and an entry on a repeated path gets a resume key of its own.
- The final path must stay inside the save folder.

Code: `onedrop_proto::path::sanitize_rel_path`.

Where things are saved:
- Each top-level folder of an offer is saved into a **new** folder: `Photos`, or `Photos (1)` if that name is taken. A sender can never add files to a folder that already existed. A note in `.onedrop-partial` lets an interrupted transfer of the same content from the same device resume into the folder it started. The note also records which folder it was (its file system identity), so a folder deleted and made again by someone else is not reused.
- A file never replaces an existing one: `photo.jpg` becomes `photo (1).jpg`.
- Received files are marked as downloaded (`com.apple.quarantine` on macOS, a `Zone.Identifier` stream on Windows), so the system checks them before they run.

---

## 8. Errors

```rust
enum ErrorCode {
    IncompatibleVersion, // 0
    BadMessage,          // 1
    UnknownTransfer,     // 2
    NoSpace,             // 3
    IoError,             // 4
    Internal,            // 5
}
```

---

## 9. WebRTC mapping (Phase 2, draft)

With a browser, the same messages travel over WebRTC DataChannels:
- `ctl` channel (reliable, ordered): `Control` frames.
- `d0`…`d3` channels (reliable, ordered): data frames. Because of the browser's message size limit, each chunk is split into 64 KiB messages. The first message is the `ChunkHeader` frame; the rest are raw bytes.
- Backpressure: `bufferedAmountLowThreshold` = 1 MiB.
