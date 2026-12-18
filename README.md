# One Drop

Same Wi‑Fi / LAN pe devices ke darmiyan text, files aur folders share karo: kisi bhi type aur kisi bhi size (MBs se GBs) ki file.
Fast (QUIC), reliable (chunk hashing + resume), aur end‑to‑end encrypted.

**Platforms:** macOS · Windows · Linux · Android · iOS · Website

**Status:** Phase 0 (core engine + CLI). Tauri app Phase 1 mein aayegi. Dekhiye [roadmap](docs/ARCHITECTURE.md#10-roadmap).

## Docs

- [Architecture](docs/ARCHITECTURE.md): features, layers, stack, roadmap
- [Protocol](docs/PROTOCOL.md): discovery, wire format, transfer flow, resume

## Repo

```
crates/
  onedrop-proto/   # wire protocol: messages, framing, chunk/resume logic (IO-free, WASM-ready)
  onedrop-core/    # engine: identity, QUIC + pinned mTLS, mDNS, send/receive, resume journal
  onedrop-cli/     # `onedrop` command: id, list, receive, send
docs/
```

## Development

Zaroori tools: Rust (rustup). App ke liye baad mein Node 20+, pnpm (`corepack enable`), Xcode aur Android SDK + NDK bhi chahiye honge.

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p onedrop-cli     # binary: target/release/onedrop
```

## Do machines pe try karo

Dono machines ek hi Wi‑Fi pe hon.

Lene wali machine pe:

```bash
onedrop receive
```

Yeh apna naam, IP aur fingerprint dikhata hai, aur files `Downloads/One Drop` mein save karta hai. Har transfer pe "Accept? [y/N]" poochta hai; `--yes` lagao to sab khud accept.

Bhejne wali machine pe:

```bash
onedrop list
```

```bash
onedrop send ~/Movies/trip.mp4 ~/Pictures/album --to "blue fox"
```

```bash
onedrop send --text "meeting 5 baje" --to "blue fox"
```

- `--to` mein device ka naam (ya us ka hissa) do. mDNS fingerprint khud pin kar deta hai.
- Agar mDNS na chale (kuch routers block karte hain) to IP aur fingerprint do: `--to 192.168.1.8:47820 --fp <receiver ka fingerprint>`.
- Dono screens pe "verification code" ek jaisa hona chahiye.
- Transfer beech mein toot jaye to wahi command dobara chalao. Jo data pahunch chuka hai woh dobara nahi jata.

Windows/macOS firewall pehli baar UDP port 47820 ki ijazat maang sakta hai.
