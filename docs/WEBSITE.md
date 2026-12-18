# One Drop website

The website is the One Drop interface running on its own in a browser, at
<https://huraira-younas.github.io/one_drop/>. Nothing is installed. It sends
to other browsers on the website and to the One Drop app, which runs the same
browser engine inside its web view next to its Rust engine.

GitHub Pages serves only static files, so there is no server of our own.
Devices find each other through public **Nostr relays** and connect with
**WebRTC**. Files go directly between the two devices, encrypted by WebRTC
(DTLS); a relay only carries a few small, encrypted messages to set up the
connection.

The code is in `apps/client/src/web/`:

| File | What it does |
|---|---|
| `relay.ts` | Connections to the relays, publishing and receiving events |
| `lobby.ts` | Rooms: who is here (hello / bye) and WebRTC set-up messages |
| `identity.ts` | The device key and the signed proof used for the code check |
| `link.ts` | One WebRTC connection to one device, and its control channel |
| `engine.ts` | Sending and receiving, history, trust, settings |
| `store.ts` | Where received files go: OPFS and a `.zip` in the browser, the save folder in the app |

## Rooms

A room is a string that both devices know. Everything sent in a room is
encrypted with a key derived from that string, so the relays see only
ciphertext and a topic hash:

```
network room:
  topic = sha256("onedrop-topic-v1:" + room)
  key   = HKDF-SHA256(ikm = room, salt = "onedrop-room-v1") → AES-256-GCM
code room:
  64 bytes = PBKDF2-SHA256(room, salt = "onedrop-code-room-v1", 200,000 rounds)
  topic = hex(first 32 bytes), key = last 32 bytes → AES-256-GCM
```

Topics are public: anyone who subscribes to the relays sees them. The slow
PBKDF2 step makes guessing a code from its topic take years instead of
minutes; a network room's name, the public IP address, is no secret at all.

- **Network room:** `v4:<public IPv4>` or `v6:<first 64 bits of the IPv6
  address>`. Devices behind the same router share it, so they find each
  other on their own, like the app's mDNS. The address comes from a STUN
  server (`stun.l.google.com:19302`, `stun.cloudflare.com:3478`).
- **Code room:** `code:<8 characters>`. Every page and app has a random code
  (shown as `K7P2-9XQM`, with a QR code and a `#join=` link). Typing someone's
  code joins their code room, which works across networks too, for example
  when a router hides devices from each other or a phone is on mobile data.

Events are Nostr kind `21050` (ephemeral: relays pass them on without keeping
them), tagged `["x", topic]`, signed with a throwaway key made for each page
load. Messages older than 60 seconds are dropped, and so is an event whose id
is not the hash of its contents, so one relay cannot hide another's copy. The relays are listed in
`relay.ts`; a page uses all of them at once, so one relay being down changes
nothing.

Inside a room:

| Message | Meaning |
|---|---|
| `hello` | id, name, kind and system of a device; sent every 8 s and when a new device appears |
| `bye` | the page is closing |
| `sig` | a WebRTC offer, answer or ICE candidate for one device |

A device that is no longer heard from for 25 s leaves the radar. A `hello`
is only a hint: names are cleaned of control, direction-changing and
invisible characters, and a device proves its id only over a connection
(below). A page keeps at most 256 devices and 32 connections, drops a
connection that has not proven its id within 30 s, and starts one only for an
offer.

## Identity and the code check

Each browser keeps an ECDSA P-256 key in IndexedDB that cannot be exported.
The device id is the first 32 hex digits of `sha256(public key)`.

When two devices connect, each signs

```
"onedrop-web-proof-v2\n" + both DTLS fingerprints (sorted) + "\n" + its own id + "\n" + the other's id
```

over the new connection's control channel. The other side checks the
signature and that the key matches the id. The DTLS fingerprints tie the
signature to this very connection, so a relay or anyone in the middle cannot
pass off its own connection as the device, and naming both ids means a proof
cannot be sent back to the device that made it. Once proven, a connection
takes no new offer (data channels need none), so its keys cannot change.

Both screens then show the same 6-digit code:

```
sha256("onedrop-web-code-v1" + sorted DTLS fingerprints + sorted ids) mod 1,000,000
```

The first time a browser sends to a device, the user compares the codes
before anything (file names included) is sent, as in the app. A trusted
device is remembered by its id.

Only one tab of a browser can use the device's key at a time: a newly opened
tab takes over and an older one stops and says so.

## Transfers

Every connection has a `ctl` data channel for JSON control messages:
`offer`, `answer`, `pause`, `resume`, `cancel`, `done`, `check` and `id`. Each
transfer then gets its own data channel, labelled with the transfer id:

1. The sender sends `offer` (kind, name, number of files, total size, and the
   text itself for text).
2. The receiver shows it (or accepts it at once for a trusted device) and
   answers.
3. For each file the sender sends `{t:"file", path, size}`, then the bytes in
   pieces of up to 64 KB, then `{t:"end"}`.
4. The receiver acknowledges every 2 MB it has written (`{t:"ack", n}`). The
   sender keeps at most 16 MB unacknowledged and waits while more than 4 MB
   sits in the channel's buffer, so a slow disk or phone never makes either
   side hold a whole file in memory.

The receiver checks every path (no `..`, no absolute paths, no hidden control
characters) and that the sizes add up to what the offer said.

**Where files go**

- In a browser, files are written to the page's private storage (OPFS) as they
  arrive, then handed to the browser's download. Several files or a folder
  become one `.zip` (stored, not compressed, so it is fast; ZIP64 for big
  files). Browsers without OPFS keep the pieces in memory instead.
- In the app, the web view passes the bytes to Rust (`web_save_*` commands),
  which writes them with the same rules as files from another app: a new
  folder for each received folder, no file ever replaced, partial files in
  `.onedrop-partial/` until complete, and the system's download mark.

## Limits

- The website needs internet access to find devices (relays and STUN). The
  files themselves go directly over the local network when both devices are
  on it.
- If WebRTC cannot connect directly (some company networks, or two phones on
  mobile data behind strict NATs), the transfer fails; there is no relay
  (TURN) server.
- Browser transfers do not resume after a dropped connection; send again.
- A text can be up to about 60 KB; send a longer one as a file.
- The app answers browsers only while it runs. On Linux, the system web view
  (WebKitGTK) may be built without WebRTC; the app then says so in Settings.
- A browser cannot send files from a path or the share menu, only files picked
  or dropped on the page.

## Privacy

- Relays see when a device is online, its IP address and the topic hash of
  its rooms. A throwaway relay key is used for each page load.
- A **network room** is like the local network itself: its key comes from the
  public IP address, so a relay, or anyone who knows that address, can read
  its messages (device names and connection set-up) and appear in it. That is
  why a new device must be checked with the code before files move, and why
  what was accepted is enforced: the file count, names and total size the
  offer gave, with no more bytes in memory than a 16 MB window.
- A **code room** stays private to people who know the code.
- The STUN server sees the device's public IP address, as with any WebRTC
  call.
- The app can turn this off: **Settings → Browsers**. It then uses no relays
  or STUN at all.

## Hosting

`.github/workflows/pages.yml` builds the interface with
`ONEDROP_WEB_BASE=/<repository>/` and publishes it with GitHub Pages on every
push to `main` that changes it.

To run it locally:

```bash
npm run web          # http://localhost:1420; open it in two tabs or two browsers
```

Add `?as=a` and `?as=b` to try two devices in one browser (each gets its own
key and settings), or `?mock` for the old sample-data preview.
