// Who is around, for browsers. Devices meet in "rooms":
//  - the network's room, keyed by the public IP address that STUN reports.
//    Devices behind one router share it, so they find each other on their own
//    (the same idea as AirDrop's "nearby", minus the radio);
//  - a code room, for when that fails (IPv6, two networks): one device shows
//    a code or QR code and the other types or scans it.
// A room's key never leaves the device. Relays see the room's topic (a hash)
// and AES-GCM ciphertext.

import { RELAYS, Relays } from './relay';
import { b64, cleanLabel, dec, enc, hex, sha256Hex, unb64 } from './util';

export const STUN = ['stun:stun.l.google.com:19302', 'stun:stun.cloudflare.com:3478'];

export interface Hello {
  id: string;
  name: string;
  os: string;
  kind: string;
  /** The One Drop app's own device id, so an app can hide a browser-path
   *  duplicate of a device it already sees on the network. */
  app?: string;
}

/** WebRTC session descriptions and candidates, passed between two devices. */
export type Signal =
  | { sdp: RTCSessionDescriptionInit }
  | { ice: RTCIceCandidateInit | null };

type Wire =
  | ({ t: 'hello'; ts: number } & Hello)
  | { t: 'bye'; ts: number; id: string }
  | { t: 'sig'; ts: number; from: string; to: string; data: Signal };

interface Room {
  key: string;
  topic: string;
  aes: CryptoKey;
}

/** Rounds of PBKDF2 for a code room. Relays (and anyone listening to them)
 *  see room topics; this makes trying every 8-character code against them
 *  take months instead of minutes. */
const CODE_ROUNDS = 200_000;

async function makeRoom(key: string): Promise<Room> {
  if (key.startsWith('code:')) {
    const ikm = await crypto.subtle.importKey('raw', enc.encode(key), 'PBKDF2', false, ['deriveBits']);
    const bits = new Uint8Array(
      await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: enc.encode('onedrop-code-room-v1'), iterations: CODE_ROUNDS }, ikm, 512),
    );
    const aes = await crypto.subtle.importKey('raw', bits.slice(32), 'AES-GCM', false, ['encrypt', 'decrypt']);
    return { key, topic: hex(bits.slice(0, 32)), aes };
  }
  // A network room's name is the network's public address, which is no
  // secret: these rooms are like the local network itself, open to anyone
  // who is (or claims to be) on it.
  const ikm = await crypto.subtle.importKey('raw', enc.encode(key), 'HKDF', false, ['deriveKey']);
  const aes = await crypto.subtle.deriveKey(
    { name: 'HKDF', hash: 'SHA-256', salt: enc.encode('onedrop-room-v1'), info: new Uint8Array() },
    ikm,
    { name: 'AES-GCM', length: 256 },
    false,
    ['encrypt', 'decrypt'],
  );
  return { key, topic: sha256Hex('onedrop-topic-v1:' + key), aes };
}

/** Rooms already worked out, by name (code rooms are slow to make). */
const made = new Map<string, Promise<Room>>();
const roomFor = (key: string) => {
  let r = made.get(key);
  if (!r) {
    r = makeRoom(key);
    made.set(key, r);
    r.catch(() => made.delete(key));
  }
  return r;
};

/** This network's public addresses, from a STUN server. Empty when offline.
 *  A v6 address is cut to its /64 prefix: one network, many device addresses. */
export async function networkRooms(timeoutMs = 4000): Promise<string[]> {
  if (typeof RTCPeerConnection === 'undefined') return [];
  const pc = new RTCPeerConnection({ iceServers: [{ urls: STUN }] });
  const found = new Set<string>();
  try {
    pc.createDataChannel('probe');
    await pc.setLocalDescription(await pc.createOffer());
    await new Promise<void>((done) => {
      const timer = setTimeout(done, timeoutMs);
      pc.onicecandidate = (e) => {
        if (!e.candidate) {
          clearTimeout(timer);
          return done();
        }
        const c = e.candidate;
        const type = c.type ?? / typ (\w+)/.exec(c.candidate)?.[1];
        const addr = c.address ?? c.candidate.split(' ')[4];
        if (type !== 'srflx' || !addr) return;
        if (addr.includes(':')) found.add('v6:' + v6Prefix(addr));
        else found.add('v4:' + addr);
        // One v4 answer is enough to start; v6 may follow on its own.
        if ([...found].some((f) => f.startsWith('v4:'))) setTimeout(done, 300);
      };
    });
  } catch {
    // No WebRTC or no network: only code rooms work.
  } finally {
    pc.close();
  }
  return [...found];
}

function v6Prefix(addr: string): string {
  const [head, tail = ''] = addr.split('::');
  const a = head ? head.split(':') : [];
  const b = tail ? tail.split(':') : [];
  const full = addr.includes('::') ? [...a, ...Array(8 - a.length - b.length).fill('0'), ...b] : a;
  return full
    .slice(0, 4)
    .map((g) => parseInt(g || '0', 16).toString(16))
    .join(':');
}

/** Codes people can read out: no 0/O, 1/I/L. 8 characters = 40 bits. */
const ALPHABET = '23456789ABCDEFGHJKMNPQRSTUVWXYZ';
export function newCode(): string {
  const r = crypto.getRandomValues(new Uint8Array(8));
  return [...r].map((x) => ALPHABET[x % ALPHABET.length]).join('');
}
export function cleanCode(text: string): string | null {
  const m = /[#&?]join=([\w-]+)/.exec(text);
  const c = (m ? m[1] : text).toUpperCase().replace(/[^0-9A-Z]/g, '');
  return c.length === 8 && [...c].every((ch) => ALPHABET.includes(ch)) ? c : null;
}
export const showCode = (c: string) => c.slice(0, 4) + '-' + c.slice(4);

const MAX_AGE = 60_000;
const HELLO_EVERY = 8_000;

export class Lobby {
  private relays: Relays;
  private rooms = new Map<string, Room>();
  /** Where each device was last heard, so answers go to that room only. */
  private heardIn = new Map<string, string>();
  private timer = 0;
  private hidden = false;

  constructor(
    private myId: string,
    private hello: () => Hello,
    private on: {
      hello: (h: Hello, room: string) => void;
      bye: (id: string) => void;
      signal: (from: string, data: Signal) => void;
      status: () => void;
    },
  ) {
    this.relays = new Relays(
      (topic, content) => void this.receive(topic, content),
      () => on.status(),
      RELAYS,
    );
    this.timer = window.setInterval(() => this.announce(), HELLO_EVERY);
    window.addEventListener('pagehide', this.onHide);
  }

  private onHide = () => this.leave();
  private turn = 0;

  /** Where a device was last heard, so signals to it go there. Kept small:
   *  anyone in a room can make up ids. */
  private heard(id: string, room: string) {
    if (this.heardIn.size >= 512 && !this.heardIn.has(id)) this.heardIn.clear();
    this.heardIn.set(id, room);
  }

  get connected() {
    return this.relays.connected;
  }

  roomKeys() {
    return [...this.rooms.keys()];
  }

  async setRooms(keys: string[]) {
    const turn = ++this.turn;
    const rooms = await Promise.all(keys.map(roomFor));
    // A later call won the race.
    if (turn !== this.turn) return;
    this.rooms = new Map(rooms.map((r) => [r.key, r]));
    this.relays.setTopics([...this.rooms.values()].map((r) => r.topic));
    this.announce();
  }

  /** Hidden: stop saying hello and say goodbye; still answer signals. */
  setHidden(hidden: boolean) {
    if (hidden === this.hidden) return;
    this.hidden = hidden;
    if (hidden) {
      for (const room of this.rooms.values()) {
        if (!room.key.startsWith('code:')) void this.send(room, { t: 'bye', ts: Date.now(), id: this.myId });
      }
    } else this.announce();
  }

  announce() {
    // Hidden devices still answer in code rooms: someone typed their code.
    for (const room of this.rooms.values()) {
      if (this.hidden && !room.key.startsWith('code:')) continue;
      void this.send(room, { t: 'hello', ts: Date.now(), ...this.hello() });
    }
  }

  leave() {
    for (const room of this.rooms.values()) void this.send(room, { t: 'bye', ts: Date.now(), id: this.myId });
  }

  signal(to: string, data: Signal) {
    const where = this.heardIn.get(to);
    const rooms = where && this.rooms.has(where) ? [this.rooms.get(where)!] : [...this.rooms.values()];
    for (const room of rooms) void this.send(room, { t: 'sig', ts: Date.now(), from: this.myId, to, data });
  }

  private async send(room: Room, msg: Wire) {
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const ct = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, room.aes, enc.encode(JSON.stringify(msg))));
    const out = new Uint8Array(12 + ct.length);
    out.set(iv);
    out.set(ct, 12);
    this.relays.publish(room.topic, b64(out));
  }

  private async receive(topic: string, content: string) {
    const room = [...this.rooms.values()].find((r) => r.topic === topic);
    if (!room) return;
    let msg: Wire;
    try {
      const raw = unb64(content);
      const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: raw.subarray(0, 12) }, room.aes, raw.subarray(12));
      msg = JSON.parse(dec.decode(plain));
    } catch {
      return; // Not for us, or tampered with.
    }
    if (typeof msg?.ts !== 'number' || Math.abs(Date.now() - msg.ts) > MAX_AGE) return;
    if (msg.t === 'hello') {
      if (typeof msg.id !== 'string' || msg.id === this.myId || !/^[0-9a-f]{32}$/.test(msg.id)) return;
      this.heard(msg.id, room.key);
      const { id, name, os, kind, app } = msg;
      const appId = typeof app === 'string' && app.length <= 128 ? app : undefined;
      this.on.hello({ id, name: cleanLabel(name) || 'Device', os: cleanLabel(os, 16), kind: cleanLabel(kind, 16), app: appId }, room.key);
    } else if (msg.t === 'bye') {
      if (typeof msg.id === 'string' && msg.id !== this.myId) this.on.bye(msg.id);
    } else if (msg.t === 'sig') {
      if (msg.to !== this.myId || typeof msg.from !== 'string' || msg.from === this.myId) return;
      if (!/^[0-9a-f]{32}$/.test(msg.from) || !msg.data || typeof msg.data !== 'object') return;
      this.heard(msg.from, room.key);
      this.on.signal(msg.from, msg.data);
    }
  }

  /** Stops for good. `quiet`: says no goodbye, because another tab now
   *  speaks for this device. */
  close(quiet = false) {
    window.clearInterval(this.timer);
    window.removeEventListener('pagehide', this.onHide);
    if (!quiet) this.leave();
    this.relays.close();
  }
}
