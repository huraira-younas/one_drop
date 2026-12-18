# One Drop Protocol — v1 (draft)

Yeh document batata hai ke do One Drop devices aapas mein kaise dhoondte hain, kaise connect hote hain aur files kaise bhejte hain.
Iska code `crates/onedrop-proto` mein hai: sirf types, encoding aur pure logic (koi network ya disk IO nahi), is liye yahi crate WASM ke zariye browser mein bhi chalta hai.

> **Rule:** wire pe jo enum ya struct jata hai, uske fields ya variants ki **tarteeb kabhi mat badlo**. Naya variant sirf aakhir mein add karo. postcard encoding mein variant ka number hi uski pehchan hai.

---

## 1. Constants

| Naam | Value |
|---|---|
| Protocol version | `1` |
| QUIC ALPN | `onedrop/1` |
| QUIC port (UDP) | `47820` (busy ho to OS koi bhi port de, discovery mein asal port jata hai) |
| mDNS service | `_onedrop._udp.local.` |
| Multicast announce | `239.255.77.77:47821` (IPv4) |
| Default chunk size | 4 MiB (`1 << 22`) |
| Allowed chunk size | 64 KiB se 16 MiB, aur power of two |
| Max control frame | 16 MiB (hazaron files wala folder bhi ek `Offer` mein aa jaye) |
| Max inline text | 256 KiB (is se bada text `.txt` file ban ke jata hai) |

---

## 2. Identity

- Pehli baar app chale to ek **ECDSA P‑256** keypair aur self‑signed X.509 cert banta hai aur disk pe save hota hai.
- `fingerprint = SHA-256(cert ka SubjectPublicKeyInfo DER)`: 32 bytes.
- `device_id = fingerprint[0..16]`: 16 bytes, text mein lowercase hex.
- Cert dobara bane (expire ho jaye) to bhi same key rahe, is liye `device_id` nahi badalta.

### Verification code (SAS)

Pehli pairing pe dono screens pe ek 6‑digit code dikhta hai. User dono match kar le to MITM nahi ho sakta.

```
a, b = dono fingerprints, chhota pehle (byte-wise sort)
h    = BLAKE3("onedrop/sas/v1" || a || b)
code = u32_be(h[0..4]) % 1_000_000   → 6 digits, zero-padded, "123 456"
```

---

## 3. Discovery

### 3.1 mDNS / DNS-SD

- Service type `_onedrop._udp.local.`, instance name = device ka naam.
- TXT record:

| Key | Matlab | Misal |
|---|---|---|
| `v` | protocol version | `1` |
| `id` | device_id (hex) | `9f2c…` |
| `n` | device name | `Blue Fox` |
| `t` | device kind | `desktop` / `mobile` / `web` / `cli` |
| `os` | OS | `macos` / `windows` / `linux` / `android` / `ios` |
| `fp` | fingerprint (hex, 64 chars) | `ab12…` |

Port SRV record se milta hai.

### 3.2 UDP multicast announce

Jab mDNS kaam na kare to `239.255.77.77:47821` pe yeh packet bheja jata hai:

```
"ODRP" (4 bytes magic) | version: u8 | postcard(Announce)

Announce {
    device: DeviceInfo,
    port: u16,             // QUIC port
    fingerprint: [u8; 32],
    want_reply: bool,      // true = "jo sun raha hai, mujhe unicast reply do"
}
```

- App shuru hote hi `want_reply = true` ke saath bhejti hai, phir har 5 sec heartbeat (`want_reply = false`).
- `want_reply = true` sunne wala device bhejne wale ke IP pe port 47821 pe unicast reply karta hai.
- 15 sec tak koi announce na aaye to device list se hata do.

### 3.3 Subnet scan fallback

Multicast blocked ho to apne /24 subnet ke har IP pe QUIC handshake try karo (max 32 parallel, 300 ms timeout).

### 3.4 QR code

```
onedrop://pair?v=1&h=192.168.1.5:47820&fp=<hex fingerprint>&n=<url-encoded name>&t=<one-time token>
```

QR se aaya `fp` pin hota hai. Is liye QR se connect karna SAS ke barabar secure hai.

---

## 4. Connection (QUIC)

- Bhejne wala **client** hai, lene wala **server**.
- TLS 1.3, ALPN `onedrop/1`. **Dono taraf cert** (mutual TLS), taake receiver ko pata ho ke file kaun bhej raha hai.
- Verifier CA nahi dekhta. Woh peer ke cert ka fingerprint nikal ke usay discovery/QR/trusted list wale fingerprint se match karta hai (pinning).
- Transport tuning:
  - idle timeout 30 sec, keep‑alive 5 sec
  - stream receive window 16 MiB, connection receive window 64 MiB
  - max concurrent uni streams 16

### 4.1 Framing

Har frame: `u32 big-endian length` + utne bytes ka postcard payload.

### 4.2 Streams

| Stream | Kaun kholta hai | Pehla byte | Content |
|---|---|---|---|
| Control | client (pehla bidi stream) | koi nahi | `Control` frames, dono taraf |
| Data | client (uni streams, shuru mein 4) | `0x01` | `ChunkHeader` frame + raw chunk bytes, baar baar |

---

## 5. Control messages

```rust
enum Control {
    Hello(Hello),           // 0  dono taraf, sab se pehle
    Offer(Offer),           // 1  sender → receiver
    Accept(Accept),         // 2  receiver → sender
    Decline(Decline),       // 3  receiver → sender
    Pause(TransferId),      // 4  dono taraf
    Resume(TransferId),     // 5  dono taraf
    Cancel(Cancel),         // 6  dono taraf
    ChunkNack(ChunkNack),   // 7  receiver → sender: chunk kharab tha, dobara bhejo
    FileDone(FileDone),     // 8  sender → receiver: file ke saare chunks bhej diye
    FileResult(FileResult), // 9  receiver → sender: file verify hui ya nahi
    TransferDone(TransferId), // 10 receiver → sender: sab kuch save ho gaya
    Error(ErrorMsg),        // 11
}
```

Asal structs `crates/onedrop-proto/src/messages.rs` mein hain. Ahem fields:

- **Hello**: `protocol_version`, `DeviceInfo { id, name, kind, os, app_version }`. Version match na ho to `Error(IncompatibleVersion)` bhej ke connection band.
- **Offer**: `transfer_id` (16 random bytes) aur payload:
  - `Text { text }`, ya
  - `Files { entries, total_bytes }`. Har `OfferEntry` mein: `file_id: u32`, `rel_path` (hamesha `/` se alag), `kind` (File/Dir), `size`, `modified_unix_ms`, `mime`, `chunk_size`.
- **Accept**: jo files chahiye unki list. Har ek ke saath `have: Vec<ChunkRange>`, yani jo chunks receiver ke paas pehle se hain (resume). List mein jo file nahi, woh skip.
- **ChunkHeader** (data stream pe): `transfer_id`, `file_id`, `index: u64`, `len: u32`, `hash: [u8; 32]` (us chunk ka BLAKE3).

---

## 6. Transfer flow

```
Sender (client)                               Receiver (server)
   │  QUIC connect (ALPN onedrop/1, mTLS, fingerprint pin)
   │  control stream kholo
   │── Hello ─────────────────────────────────────►│
   │◄──────────────────────────────────────── Hello│
   │── Offer ─────────────────────────────────────►│  UI: Accept / Decline
   │◄────────────────────────── Accept{have ranges}│
   │══ data streams: ChunkHeader + bytes ═════════►│  hash check → pwrite → journal
   │◄────────────────────── ChunkNack (agar kharab)│
   │── FileDone{root} ────────────────────────────►│  root match → fsync → rename
   │◄────────────────────────────── FileResult{ok}│
   │◄──────────────────────────────── TransferDone│
   │  connection band
```

**Text** ke liye: `Offer(Text)` → `Accept` (khaali list) → `TransferDone`.

### 6.1 Chunks

- `chunk_count = ceil(size / chunk_size)`. Khaali file (size 0) ka 0 chunks hai.
- Chunk `i` ka offset `i * chunk_size`, aur aakhri chunk chhota ho sakta hai.
- Sender saare missing chunks ki ek queue banata hai. Har data stream queue se agla chunk uthata hai. Is tarah chhoti files ek hi stream pe line se chali jati hain, har file ka alag handshake nahi hota.
- Receiver chunks kisi bhi order mein le sakta hai aur unhe seedha offset pe likhta hai (file pehle se preallocated hoti hai).

### 6.2 Integrity

1. **Har chunk**: receiver bytes ka BLAKE3 nikal ke header ke `hash` se milata hai. Match na ho to chunk discard hota hai aur `ChunkNack` jata hai.
2. **Poori file**: `root = BLAKE3("onedrop/root/v1" || hash_0 || hash_1 || … || hash_{n-1})`.
   - Receiver yeh apne journal ke saved chunk hashes se banata hai.
   - Sender jo chunks bhejta hai unke hash pehle se uske paas hote hain. Resume mein skip hue chunks ko woh disk se dobara parh ke hash karta hai. Local disk network se kahin tez hai, aur is se pakka ho jata hai ke source file beech mein badli nahi.
   - Root match na ho to `FileResult{ok: false}` jata hai. Receiver partial file delete karta hai, aur woh file dobara shuru se aati hai.

### 6.3 Resume

- Receiver har file ke liye ek **resume key** banata hai:
  ```
  resume_key = BLAKE3("onedrop/resume/v1" || peer_device_id || u64_le(len(rel_path)) || rel_path
                     || u64_le(size) || modified || u32_le(chunk_size))[0..16]

  modified = 0x00 (agar pata nahi)  ya  0x01 || i64_le(modified_unix_ms)
  ```
  `peer_device_id` TLS se authenticated hai, is liye koi doosra device kisi aur ki adhoori file mein data nahi daal sakta.
- Adhoori file `<save folder>/.onedrop-partial/<resume_key hex>.part` mein likhi jati hai, aur uske saath ek sidecar journal `<resume_key hex>.journal`:
  ```
  header (32 bytes):  "ODJ1" | resume_key [16] | u64_le(size) | u32_le(chunk_size)
  record (40 bytes):  u64_le(chunk index) | chunk BLAKE3 [32]     (har stored chunk ka ek record, append)
  ```
- Record chunk ke bytes disk pe likhne ke **baad** append hota hai, aur fsync nahi hota. Resume pe receiver har claimed chunk dobara parh ke hash karta hai, aur sirf match hone wale chunks rakhta hai. Is liye crash ke baad bhi ghalat data "complete" nahi mana jata.
- Naye `Offer` pe agar resume key journal mein mil jaye to `Accept.have` mein completed ranges jati hain.
- Bitmap wire pe `ChunkRange { start, end }` (end exclusive) ki list ban ke jata hai, taake compact rahe.

---

## 7. File names (receiver side, hamesha)

`rel_path` ko trust nahi karna. Har component pe yeh rules lagte hain:
- Khaali component, `.` aur `..` reject.
- Absolute path ya drive letter (`/x`, `C:`) reject. `\` ko bhi separator maana jata hai.
- Control characters (`0x00–0x1F`, `0x7F` waghera) reject.
- Windows‑invalid characters `< > : " | ? *` ko `_` se replace karo.
- Aakhir ke `.` aur spaces hatao.
- Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1–9`, `LPT1–9`, extension ke saath bhi) ke aage `_` lagao.
- Har component max 255 bytes, poora path max 64 components.
- Final path save folder se bahar na jaye.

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

Browser ke saath yahi messages WebRTC DataChannels pe jate hain:
- `ctl` channel (reliable, ordered): `Control` frames.
- `d0`…`d3` channels (reliable, ordered): data frames. Browser ki message limit ki wajah se har chunk 64 KiB ke messages mein toot ke jata hai. Pehla message `ChunkHeader` frame hota hai, baaki raw bytes.
- Backpressure ke liye `bufferedAmountLowThreshold` = 1 MiB.
