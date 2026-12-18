# One Drop Protocol — v1 (draft)

This document describes how two One Drop devices find each other, connect and send files.
The code lives in `crates/onedrop-proto`: types, encoding and pure logic only, with no network or disk I/O. That is why the same crate can also run in the browser through WASM.

> **Rule:** never change the **order** of fields or variants in any enum or struct that goes over the wire. Add new variants only at the end. In postcard encoding, a variant's number is its identity.

---

## 1. Constants

| Name | Value |
|---|---|
| Protocol version | `1` |
| QUIC ALPN | `onedrop/1` |
| QUIC port (UDP) | `47820` (if busy, any free port; discovery carries the real port) |
| mDNS service | `_onedrop._udp.local.` |
| Multicast announce | `239.255.77.77:47821` (IPv4) |
| Default chunk size | 4 MiB (`1 << 22`) |
| Allowed chunk size | 64 KiB to 16 MiB, a power of two |
| Max control frame | 16 MiB (so a folder with thousands of files fits in one `Offer`) |
| Max inline text | 256 KiB (longer text is sent as a `.txt` file) |

---

## 2. Identity

- On first launch, the app creates an **ECDSA P‑256** key pair and a self-signed X.509 certificate and saves them to disk.
- `fingerprint = SHA-256(DER of the certificate's SubjectPublicKeyInfo)`: 32 bytes.
- `device_id = fingerprint[0..16]`: 16 bytes, written as lowercase hex.
- If the certificate is regenerated (for example after it expires), the key stays the same, so `device_id` does not change.

### Verification code (SAS)

On the first pairing, both screens show a 6-digit code. If the user checks that both match, a man-in-the-middle is not possible.

```
a, b = the two fingerprints, smaller first (byte-wise sort)
h    = BLAKE3("onedrop/sas/v1" || a || b)
code = u32_be(h[0..4]) % 1_000_000   → 6 digits, zero-padded, "123 456"
```

---

## 3. Discovery

### 3.1 mDNS / DNS-SD

- Service type `_onedrop._udp.local.`, instance name = the device name.
- TXT record:

| Key | Meaning | Example |
|---|---|---|
| `v` | protocol version | `1` |
| `id` | device_id (hex) | `9f2c…` |
| `n` | device name | `Blue Fox` |
| `t` | device kind | `desktop` / `mobile` / `web` / `cli` |
| `os` | OS | `macos` / `windows` / `linux` / `android` / `ios` |
| `fp` | fingerprint (hex, 64 chars) | `ab12…` |

The port comes from the SRV record.

### 3.2 UDP multicast announce

*Planned: the packet format exists in `onedrop-proto`, but the engine does not send it yet.*

When mDNS does not work, this packet is sent to `239.255.77.77:47821`:

```
"ODRP" (4-byte magic) | version: u8 | postcard(Announce)

Announce {
    device: DeviceInfo,
    port: u16,             // QUIC port
    fingerprint: [u8; 32],
    want_reply: bool,      // true = "whoever hears this, send me a unicast reply"
}
```

- The app sends it with `want_reply = true` at startup, then as a heartbeat every 5 s (`want_reply = false`).
- A device that hears `want_reply = true` sends a unicast reply to the sender's IP on port 47821.
- A device that sends nothing for 15 s is removed from the list.

### 3.3 Subnet scan fallback

*Planned.*

If multicast is blocked, try a QUIC handshake with every IP in the local /24 subnet (at most 32 in parallel, 300 ms timeout).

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
  - stream receive window 16 MiB, connection receive window 64 MiB
  - max concurrent uni streams 16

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
}
```

The real structs are in `crates/onedrop-proto/src/messages.rs`. Key fields:

- **Hello:** `protocol_version`, `DeviceInfo { id, name, kind, os, app_version }`. On a version mismatch, send `Error(IncompatibleVersion)` and close the connection.
- **Offer:** `transfer_id` (16 random bytes) and a payload:
  - `Text { text }`, or
  - `Files { entries, total_bytes }`. Each `OfferEntry` has `file_id: u32`, `rel_path` (always `/`-separated), `kind` (File/Dir), `size`, `modified_unix_ms`, `mime`, `chunk_size`.
- **Accept:** the list of files wanted. Each comes with `have: Vec<ChunkRange>`, the chunks the receiver already holds (resume). Files missing from the list are skipped.
- **ChunkHeader** (on data streams): `transfer_id`, `file_id`, `index: u64`, `len: u32`, `hash: [u8; 32]` (the chunk's BLAKE3).

---

## 6. Transfer flow

```
Sender (client)                               Receiver (server)
   │  QUIC connect (ALPN onedrop/1, mTLS, fingerprint pin)
   │  open the control stream
   │── Hello ─────────────────────────────────────►│
   │◄──────────────────────────────────────── Hello│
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

### 6.1 Chunks

- `chunk_count = ceil(size / chunk_size)`. An empty file (size 0) has 0 chunks.
- Chunk `i` starts at offset `i * chunk_size`; the last chunk may be shorter.
- The sender puts every missing chunk in one queue. Each data stream takes the next chunk from the queue. This way small files flow one after another on the same stream, with no per-file handshake.
- The receiver accepts chunks in any order and writes each one straight at its offset (the file is preallocated).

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
- On the wire, the bitmap is sent as a list of `ChunkRange { start, end }` (end exclusive) to keep it compact.

---

## 7. File names (always checked on the receiver)

Never trust `rel_path`. Every component goes through these rules:
- Reject empty components, `.` and `..`.
- Reject absolute paths and drive letters (`/x`, `C:`). `\` is also treated as a separator.
- Reject control characters (`0x00–0x1F`, `0x7F` and so on).
- Replace characters that are invalid on Windows, `< > : " | ? *`, with `_`.
- Strip trailing `.` and spaces.
- Prefix Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1–9`, `LPT1–9`, also with an extension) with `_`.
- At most 255 bytes per component and 64 components per path.
- The final path must stay inside the save folder.

Code: `onedrop_proto::path::sanitize_rel_path`.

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
