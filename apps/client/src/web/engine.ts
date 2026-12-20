// The browser engine: devices found through the lobby, transfers over WebRTC.
// It answers the same commands as the Rust engine and gives the same kind of
// snapshot, so the UI works the same in a browser and in the app. In the app
// it runs next to the Rust engine and adds browsers (and apps reached the
// browser way) to the radar; api.ts merges the two.

import { encode } from 'uqr';
import type { Item, Os, Pairing, Peer, Snapshot, Status, TrustedDevice, Visibility, Appearance } from '../types';
import { loadIdentity, type Identity } from './identity';
import { Link, type Ctl } from './link';
import { cleanCode, Lobby, networkRooms, newCode, showCode, type Hello, type Signal } from './lobby';
import { download, newInbox, zip, type FileSink, type Inbox, type Saved } from './store';
import { cleanLabel, enc, load, randomHex, save, storeKey } from './util';

/** The public address of the website, for QR codes shown by the app. */
export const SITE = 'https://huraira-younas.github.io/one_drop/';

export const WEB = 'web:';
export const isWebId = (id: string) => id.startsWith(WEB) || id.startsWith('w-');

/** What sending needs of a file. A `File` is one; in the app, files picked
 *  through the system read their bytes through Rust. */
export interface FileSource {
  name: string;
  size: number;
  slice(start: number, end: number): { arrayBuffer(): Promise<ArrayBuffer> };
}

export interface PickedFile {
  file: FileSource;
  /** Relative path, "Photos/IMG_1.jpg" for a folder. */
  path: string;
}

interface WebPeer extends Hello {
  seen: number;
  /** Rooms it was heard in. */
  rooms: Set<string>;
}

interface Outgoing {
  item: Item;
  files: PickedFile[];
  text?: string;
  link?: Link;
  ch?: RTCDataChannel;
  paused: boolean;
  wake?: () => void;
  answered?: (accept: boolean) => void;
  confirmed?: (ok: boolean) => void;
  doneAck?: () => void;
  acked: number;
  /** Called once the send is over, however it ended. */
  ended?: () => void;
}

interface Incoming {
  item: Item;
  link: Link;
  inbox?: Inbox;
  saved: Saved[];
  where?: string | null;
  sink?: FileSink;
  left: number;
  chain: Promise<void>;
  received: number;
  /** Bytes handed to storage so far; the sender must not get far ahead. */
  written: number;
  limit: number;
  /** Files started so far, and the name the offer gave. */
  files: number;
  offerName: string;
}

const PEER_TTL = 25_000;
const CHUNK_READ = 1024 * 1024;
const WINDOW = 16 * 1024 * 1024;
const ACK_EVERY = 2 * 1024 * 1024;
const MAX_TEXT = 100_000;
/** Control messages over 64 KB are dropped, so an offer carrying text stays
 *  well below that. */
const MAX_OFFER_BYTES = 60_000;
/** Offers from one device that may wait for an answer at once. */
const MAX_WAITING = 4;
/** Devices and connections kept at once; anyone in a room can make up ids. */
const MAX_PEERS = 256;
const MAX_LINKS = 32;

function detectOs(): Os {
  const ua = navigator.userAgent;
  if (/android/i.test(ua)) return 'android';
  if (/iphone|ipad|ipod/i.test(ua) || (/macintosh/i.test(ua) && navigator.maxTouchPoints > 1)) return 'ios';
  if (/mac os x|macintosh/i.test(ua)) return 'macos';
  if (/windows/i.test(ua)) return 'windows';
  if (/linux|cros/i.test(ua)) return 'linux';
  return 'other';
}

const ADJ = ['Calm', 'Bright', 'Swift', 'Quiet', 'Bold', 'Gentle', 'Clever', 'Lucky', 'Sunny', 'Brave', 'Witty', 'Happy'];
const ANIMAL = ['Heron', 'Fox', 'Otter', 'Lynx', 'Owl', 'Panda', 'Falcon', 'Koala', 'Dolphin', 'Tiger', 'Robin', 'Seal'];
const randomName = () => {
  const r = crypto.getRandomValues(new Uint8Array(2));
  return `${ADJ[r[0] % ADJ.length]} ${ANIMAL[r[1] % ANIMAL.length]}`;
};

/** A QR code as one SVG path, rows of dark runs. */
export function qrPath(text: string): { path: string; size: number } {
  const qr = encode(text, { ecc: 'M', border: 0 });
  let path = '';
  qr.data.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) {
      if (!row[x]) continue;
      let w = 1;
      while (row[x + w]) w++;
      path += `M${x} ${y}h${w}v1h-${w}z`;
      x += w;
    }
  });
  return { path, size: qr.size };
}

const safePath = (p: string) =>
  typeof p === 'string' &&
  p.length > 0 &&
  p.length < 1024 &&
  !p.startsWith('/') &&
  !p.includes('\\') &&
  p.split('/').every((c) => c && c !== '.' && c !== '..' && !/[\u0000-\u001f]/.test(c));

export interface AppSide {
  /** Rust's device id and kind, when running inside the app. */
  id: string;
  name: string;
  os: Os;
  kind: string;
}

export class WebEngine {
  me!: Identity;
  private lobby!: Lobby;
  private links = new Map<string, Link>();
  private peers = new Map<string, WebPeer>();
  items: Item[] = load<Item[]>('history', []);
  private outs = new Map<string, Outgoing>();
  private ins = new Map<string, Incoming>();
  private saved = new Map<string, Saved[]>();
  private trusted: TrustedDevice[] = load('trusted', []);
  private checked = new Set<string>();
  pairing: Pairing[] = [];
  private code = sessionStorage.getItem('onedrop.code') ?? newCode();
  private joined = new Set<string>();
  private netRooms: string[] = [];
  private subs = new Set<() => void>();
  private emitTimer = 0;
  private waitingFor = new Map<string, (id: string) => void>();
  readonly supported = typeof RTCPeerConnection !== 'undefined';
  /** One Drop was opened in another tab of this browser, which took over. */
  private elsewhere = false;
  private announced = 0;
  /** Set by the app: devices it already sees on the network. */
  hideApps = new Set<string>();
  app: AppSide | null = null;
  settings = {
    name: load<string>('name', '') || randomName(),
    appearance: load<Appearance>('appearance', 'system'),
    visibility: load<Visibility>('visibility', 'everyone'),
    autoAccept: load<boolean>('autoAccept', true),
  };
  os = detectOs();
  phone = /android|iphone|ipad|ipod|mobile/i.test(navigator.userAgent) || (navigator.maxTouchPoints > 1 && /macintosh/i.test(navigator.userAgent));
  ready: Promise<void>;

  constructor(app: AppSide | null = null) {
    this.app = app;
    sessionStorage.setItem('onedrop.code', this.code);
    save('name', this.settings.name);
    // Transfers that were moving when the page closed did not finish.
    for (const it of this.items) {
      if (['connecting', 'asking', 'waiting', 'active', 'paused', 'interrupted'].includes(it.status)) {
        it.status = 'failed';
        it.error = 'The page was closed';
      }
    }
    this.ready = this.start();
  }

  private async start() {
    if (!this.supported || !(await this.claimTab())) return;
    this.me = await loadIdentity();
    this.lobby = new Lobby(this.me.id, () => this.hello(), {
      hello: (h, room) => this.heard(h, room),
      bye: (id) => {
        this.peers.delete(id);
        this.emit();
      },
      signal: (from, data) => this.signal(from, data),
      status: () => this.emit(),
    });
    this.lobby.setHidden(this.settings.visibility === 'hidden' || this.away);
    const join = cleanCode(location.hash);
    if (join) {
      this.joined.add(join);
      history.replaceState(null, '', location.pathname + location.search);
    }
    // Code rooms work at once; the network's room follows when STUN answers,
    // so the page never waits on it.
    // Code rooms take a moment to work out; the page does not wait for them.
    void this.lobby.setRooms(this.roomKeys());
    void this.refreshRooms();
    setInterval(() => void this.refreshRooms(), 60_000);
    window.addEventListener('online', () => void this.refreshRooms());
    setInterval(() => this.tick(), 500);
  }

  /** Tabs of one browser share the device's key, so only one may use it.
   *  The newest tab takes over; older ones stop and say so. */
  private claimTab(): Promise<boolean> {
    const locks = navigator.locks;
    if (!locks || this.app) return Promise.resolve(true);
    return new Promise((ok) => {
      locks
        .request(storeKey('tab'), { steal: true }, () => {
          ok(true);
          // Held for as long as this page is open.
          return new Promise<void>(() => {});
        })
        .catch(() => {
          ok(false);
          this.stepAside();
        });
    });
  }

  private stepAside() {
    if (this.elsewhere) return;
    this.elsewhere = true;
    this.lobby?.close(true);
    for (const link of [...this.links.values()]) link.close(new Error('One Drop was opened in another tab'));
    this.peers.clear();
    this.emit();
  }

  private async refreshRooms() {
    if (this.elsewhere) return;
    this.netRooms = await networkRooms();
    if (this.elsewhere) return;
    await this.lobby.setRooms(this.roomKeys());
    this.emit();
  }

  private roomKeys() {
    return [...this.netRooms, 'code:' + this.code, ...[...this.joined].map((c) => 'code:' + c)];
  }

  private hello(): Hello {
    const name = this.app?.name ?? this.settings.name;
    if (this.app) return { id: this.me.id, name, os: this.app.os, kind: this.app.kind, app: this.app.id };
    return { id: this.me.id, name, os: this.os, kind: 'web' };
  }

  private heard(h: Hello, room: string) {
    if (!this.peers.has(h.id) && this.peers.size >= MAX_PEERS) return;
    const rooms = this.peers.get(h.id)?.rooms ?? new Set<string>();
    const newHere = !rooms.has(room);
    rooms.add(room);
    this.peers.set(h.id, { ...h, seen: Date.now(), rooms });
    // Answer right away in a room where it is new, so it sees us at once
    // (at most every 2 s, so made-up devices cannot make us flood relays).
    if (newHere && Date.now() - this.announced > 2000) {
      this.announced = Date.now();
      this.lobby.announce();
    }
    const waiting = this.waitingFor.get(room);
    if (waiting) {
      this.waitingFor.delete(room);
      waiting(WEB + h.id);
    }
    this.emit();
  }

  // --- snapshot ---------------------------------------------------------------

  subscribe(cb: () => void) {
    this.subs.add(cb);
    return () => this.subs.delete(cb);
  }

  emit() {
    if (this.emitTimer) return;
    this.emitTimer = window.setTimeout(() => {
      this.emitTimer = 0;
      this.subs.forEach((s) => s());
    }, 50);
  }

  private persist() {
    const done = this.items.filter((i) => !['connecting', 'asking', 'waiting', 'active', 'paused', 'interrupted'].includes(i.status));
    save('history', done.slice(0, 100));
  }

  peerList(): Peer[] {
    const now = Date.now();
    const out: Peer[] = [];
    for (const p of this.peers.values()) {
      if (now - p.seen > PEER_TTL) continue;
      if (p.app && this.hideApps.has(p.app)) continue;
      const trusted = this.isTrusted(p.id);
      out.push({
        id: WEB + p.id,
        name: p.name,
        os: (['macos', 'windows', 'linux', 'android', 'ios'].includes(p.os) ? p.os : 'other') as Os,
        kind: (['desktop', 'mobile', 'cli'].includes(p.kind) ? p.kind : 'web') as Peer['kind'],
        addrs: [],
        trusted,
        manual: false,
        nameClash: !trusted && this.trusted.some((t) => t.name === p.name),
      });
    }
    return out;
  }

  trustedList(): TrustedDevice[] {
    return this.trusted.map((t) => ({ ...t, id: WEB + t.id }));
  }

  /** The whole snapshot, for the website (no app around it). */
  snapshot(): Snapshot {
    const relays = this.supported ? this.lobby?.connected ?? 0 : 0;
    let problem: string | null = null;
    if (!this.supported) problem = 'This browser cannot make direct connections (WebRTC). Try Chrome, Edge, Firefox or Safari.';
    else if (this.elsewhere) problem = ELSEWHERE;
    else if (this.lobby && relays === 0) problem = 'Can’t reach the internet. The website needs it to find devices; files still go directly.';
    return {
      me: {
        id: this.me ? WEB + this.me.id : WEB,
        name: this.settings.name,
        os: this.os,
        kind: this.phone ? 'mobile' : 'desktop',
        fingerprint: this.me ? this.me.id.slice(0, 16).toUpperCase().replace(/(.{4})(?!$)/g, '$1 ') : '',
        addresses: [showCode(this.code)],
        version: __APP_VERSION__,
      },
      settings: {
        name: this.settings.name,
        appearance: this.settings.appearance,
        visibility: this.settings.visibility,
        autoAccept: this.settings.autoAccept,
        saveDir: 'Your browser’s downloads',
        trusted: this.trustedList(),
        checkUpdates: false,
      },
      peers: this.peerList(),
      items: this.items,
      network: { listening: relays > 0, discovery: true, localNetworkBlocked: false, problem },
      pairing: this.pairing,
      shared: null,
    };
  }

  private isTrusted(id: string) {
    return this.trusted.some((t) => t.id === id);
  }

  // --- links ------------------------------------------------------------------

  private link(id: string): Link {
    if (id === this.me.id) throw 'That is this device.';
    let l = this.links.get(id);
    if (l && !l.closed) return l;
    l = new Link(this.me, id, this.lobby, {
      message: (link, msg) => this.control(link, msg),
      channel: (link, ch) => this.channel(link, ch),
      closed: (link) => this.dropped(link),
    });
    this.links.set(id, l);
    return l;
  }

  private signal(from: string, data: Signal) {
    if (!/^[0-9a-f]{32}$/.test(from) || from === this.me.id) return;
    const known = this.links.get(from);
    if (known && !known.closed) return void known.signal(data);
    // Only an offer starts a new connection, and only so many at once.
    if (!('sdp' in data) || data.sdp?.type !== 'offer' || this.links.size >= MAX_LINKS) return;
    void this.link(from).signal(data);
  }

  private dropped(link: Link) {
    if (this.links.get(link.remoteId) === link) this.links.delete(link.remoteId);
    for (const o of this.outs.values()) {
      if (o.link === link && ['connecting', 'asking', 'active', 'paused'].includes(o.item.status)) {
        this.fail(o.item, 'The connection dropped. Send it again.');
        o.wake?.();
        o.confirmed?.(false);
        o.answered?.(false);
      }
    }
    for (const i of this.ins.values()) {
      if (i.link === link && ['waiting', 'active', 'paused'].includes(i.item.status)) {
        this.fail(i.item, 'The connection dropped');
        void i.inbox?.abort();
      }
    }
    this.pairing = this.pairing.filter((p) => p.peerId !== WEB + link.remoteId);
    this.emit();
  }

  private fail(item: Item, why: string) {
    item.status = 'failed';
    item.error = why;
    item.speed = 0;
    item.at = Date.now();
    this.persist();
  }

  private setStatus(item: Item, status: Status) {
    item.status = status;
    item.at = Date.now();
    if (!['connecting', 'asking', 'waiting', 'active', 'paused'].includes(status)) {
      item.speed = 0;
      item.code = null;
      this.persist();
    }
    this.emit();
  }

  // --- sending ----------------------------------------------------------------

  private newItem(peerId: string, p: Partial<Item>): Item {
    const id = peerId.slice(WEB.length);
    const peer = this.peers.get(id);
    const item: Item = {
      id: 'w-' + randomHex(6),
      dir: 'out',
      kind: 'file',
      name: '',
      count: 1,
      text: null,
      peerId,
      peerName: peer?.name ?? 'Device',
      totalBytes: 0,
      doneBytes: 0,
      resumedBytes: 0,
      speed: 0,
      status: 'connecting',
      error: null,
      code: null,
      at: Date.now(),
      peerFingerprint: null,
      peerTrusted: this.isTrusted(id),
      nameClash: false,
      confirm: false,
      ...p,
    };
    this.items.unshift(item);
    this.emit();
    return item;
  }

  sendFiles(peerId: string, files: PickedFile[], folder = false, ended?: () => void): string {
    if (this.elsewhere) throw ELSEWHERE;
    if (!files.length) throw 'Nothing to send';
    const total = files.reduce((n, f) => n + f.file.size, 0);
    const top = files[0].path.split('/')[0];
    const isFolder = folder || (files.length > 0 && files.every((f) => f.path.includes('/') && f.path.split('/')[0] === top));
    const item = this.newItem(peerId, {
      kind: isFolder ? 'folder' : files.length === 1 ? 'file' : 'files',
      name: isFolder ? top : files.length === 1 ? files[0].file.name : `${files.length} files`,
      count: files.length,
      totalBytes: total,
    });
    void this.run({ item, files, paused: false, acked: 0, ended });
    return item.id;
  }

  sendText(peerId: string, text: string): string {
    if (this.elsewhere) throw ELSEWHERE;
    if (!text.trim()) throw 'Type something to send';
    if (text.length > MAX_TEXT || enc.encode(JSON.stringify(text)).length > MAX_OFFER_BYTES) throw 'That text is too long to send. Send it as a file.';
    const item = this.newItem(peerId, { kind: 'text', name: text.slice(0, 200), text, count: 0 });
    void this.run({ item, files: [], text, paused: false, acked: 0 });
    return item.id;
  }

  private async run(o: Outgoing) {
    const { item } = o;
    this.outs.set(item.id, o);
    const remote = item.peerId.slice(WEB.length);
    try {
      await this.ready;
      const link = (o.link = this.link(remote));
      await link.ready();
      if ((item.status as Status) === 'cancelled') return;
      // First time with this device: both people compare the code.
      if (!this.isTrusted(remote) && !this.checked.has(remote)) {
        item.code = link.code;
        item.confirm = true;
        this.setStatus(item, 'asking');
        link.send({ t: 'check' });
        const ok = await new Promise<boolean>((done) => (o.confirmed = done));
        item.confirm = false;
        if (!ok) {
          // Cancelled, or the link dropped (then it already failed).
          if ((item.status as Status) !== 'failed') this.setStatus(item, 'cancelled');
          return;
        }
        this.checked.add(remote);
      }
      item.code = null;
      this.setStatus(item, 'asking');
      const answer = new Promise<boolean>((done) => (o.answered = done));
      link.send({
        t: 'offer',
        tid: item.id,
        kind: item.kind,
        name: item.name,
        count: item.count,
        total: item.totalBytes,
        text: o.text,
      });
      const accepted = await answer;
      if (item.status === 'cancelled' || item.status === 'failed') return;
      if (!accepted) return this.setStatus(item, 'declined');
      if (item.kind === 'text') {
        item.doneBytes = item.totalBytes;
        return this.setStatus(item, 'done');
      }
      this.setStatus(item, 'active');
      await this.stream(o, link);
    } catch (e) {
      if (!['cancelled', 'declined', 'done'].includes(item.status)) this.fail(item, e instanceof Error ? e.message : String(e));
      this.emit();
    } finally {
      o.ended?.();
    }
  }

  private async stream(o: Outgoing, link: Link) {
    const { item } = o;
    const ch = (o.ch = link.channel(item.id));
    const max = Math.min(link.pc.sctp?.maxMessageSize || 65536, 256 * 1024);
    const chunk = Math.max(16 * 1024, Math.min(max, 64 * 1024));
    ch.bufferedAmountLowThreshold = 1024 * 1024;
    await new Promise<void>((ok, fail) => {
      ch.onopen = () => ok();
      ch.onclose = () => fail(new Error('The connection dropped'));
    });
    ch.onmessage = (e) => {
      if (typeof e.data !== 'string') return;
      try {
        const m = JSON.parse(e.data);
        if (m.t === 'ack' && typeof m.n === 'number') {
          o.acked = Math.max(o.acked, m.n);
          o.wake?.();
        }
      } catch {
        // Ignore.
      }
    };
    ch.onclose = () => o.wake?.();
    const done = new Promise<void>((ok) => (o.doneAck = ok));
    let sent = 0;
    const live = () => item.status === 'active' || item.status === 'paused';
    const room = () =>
      new Promise<void>((ok) => {
        o.wake = ok;
        ch.onbufferedamountlow = () => ok();
        setTimeout(ok, 1000);
      });
    for (const f of o.files) {
      ch.send(JSON.stringify({ t: 'file', path: f.path, size: f.file.size }));
      for (let at = 0; at < f.file.size; ) {
        const buf = new Uint8Array(await f.file.slice(at, Math.min(at + CHUNK_READ, f.file.size)).arrayBuffer());
        for (let i = 0; i < buf.length; ) {
          while (live() && (o.paused || ch.bufferedAmount > 4 * 1024 * 1024 || sent - o.acked > WINDOW)) {
            if (ch.readyState !== 'open') throw new Error('The connection dropped');
            await room();
          }
          if (!live()) return;
          if (ch.readyState !== 'open') throw new Error('The connection dropped');
          const piece = buf.subarray(i, i + chunk);
          ch.send(piece);
          i += piece.length;
          sent += piece.length;
          item.doneBytes = sent;
        }
        at += buf.length;
      }
    }
    ch.send(JSON.stringify({ t: 'end' }));
    await Promise.race([done, new Promise((_, fail) => setTimeout(() => fail(new Error('The other device did not confirm')), 120_000))]);
    item.doneBytes = item.totalBytes;
    this.setStatus(item, 'done');
    ch.close();
  }

  // --- receiving ----------------------------------------------------------------

  private control(link: Link, msg: Ctl) {
    const remote = link.remoteId;
    if (msg.t === 'check') {
      if (this.isTrusted(remote) || !link.code || this.settings.visibility !== 'everyone') return;
      const peerId = WEB + remote;
      this.pairing = this.pairing.filter((p) => p.peerId !== peerId);
      this.pairing.push({ peerId, peerName: this.peers.get(remote)?.name ?? 'A device', code: link.code });
      setTimeout(() => {
        this.pairing = this.pairing.filter((p) => !(p.peerId === peerId && p.code === link.code));
        this.emit();
      }, 90_000);
      return this.emit();
    }
    if (msg.t === 'offer') return this.offered(link, msg);
    if (!('tid' in msg)) return;
    const out = this.outs.get(msg.tid);
    const inc = this.ins.get(msg.tid);
    if (out && out.link === link) {
      if (msg.t === 'answer') out.answered?.(!!msg.accept);
      else if (msg.t === 'done') out.doneAck?.();
      else if (msg.t === 'pause') {
        out.paused = true;
        this.setStatus(out.item, 'paused');
      } else if (msg.t === 'resume') {
        out.paused = false;
        this.setStatus(out.item, 'active');
        out.wake?.();
      } else if (msg.t === 'cancel') {
        this.setStatus(out.item, out.item.status === 'asking' ? 'declined' : 'cancelled');
        out.answered?.(false);
        out.wake?.();
        out.ch?.close();
      }
    } else if (inc && inc.link === link) {
      if (msg.t === 'cancel') {
        this.setStatus(inc.item, 'cancelled');
        void inc.inbox?.abort();
      } else if (msg.t === 'pause') this.setStatus(inc.item, 'paused');
      else if (msg.t === 'resume') this.setStatus(inc.item, 'active');
    }
  }

  private offered(link: Link, msg: Extract<Ctl, { t: 'offer' }>) {
    const remote = link.remoteId;
    if (typeof msg.tid !== 'string' || !/^w-[0-9a-f]{12}$/.test(msg.tid) || this.items.some((i) => i.id === msg.tid)) return;
    const kind = (['file', 'files', 'folder', 'text'] as const).includes(msg.kind) ? msg.kind : 'files';
    const trusted = this.isTrusted(remote);
    const no = () => link.send({ t: 'answer', tid: msg.tid, accept: false });
    if (this.settings.visibility === 'trusted' && !trusted) return no();
    const waiting = [...this.ins.values()].filter((i) => i.link === link && i.item.status === 'waiting').length;
    if (waiting >= MAX_WAITING) return no();
    const count = Number(msg.count);
    const total = Number(msg.total);
    if (kind !== 'text') {
      // What the user accepts is what may arrive: checked file by file.
      const okCount = Number.isSafeInteger(count) && count >= 1 && count <= 1_000_000 && (kind !== 'file' || count === 1);
      if (!okCount || !Number.isSafeInteger(total) || total < 0 || typeof msg.name !== 'string' || !msg.name) return no();
    }
    this.pairing = this.pairing.filter((p) => p.peerId !== WEB + remote);
    const text = kind === 'text' ? String(msg.text ?? '').slice(0, MAX_TEXT) : null;
    const peer = this.peers.get(remote);
    const item: Item = {
      id: msg.tid,
      dir: 'in',
      kind,
      name: kind === 'text' ? (text ?? '').slice(0, 200) : cleanLabel(msg.name, 200) || 'Files',
      count: kind === 'text' ? 0 : count,
      text,
      peerId: WEB + remote,
      peerName: peer?.name ?? 'A device',
      totalBytes: kind === 'text' ? 0 : total,
      doneBytes: 0,
      resumedBytes: 0,
      speed: 0,
      status: 'waiting',
      error: null,
      // Not trusted: the code on this connection, to compare with theirs.
      code: trusted ? null : link.code,
      at: Date.now(),
      peerFingerprint: remote.slice(0, 16).toUpperCase().replace(/(.{4})(?!$)/g, '$1 '),
      peerTrusted: trusted,
      nameClash: !trusted && this.trusted.some((t) => t.name === peer?.name),
      confirm: false,
    };
    this.items.unshift(item);
    this.ins.set(item.id, {
      item,
      link,
      saved: [],
      left: 0,
      chain: Promise.resolve(),
      received: 0,
      written: 0,
      limit: item.totalBytes,
      files: 0,
      offerName: kind === 'text' ? '' : msg.name,
    });
    this.emit();
    if (trusted && this.settings.autoAccept) this.respond(item.id, true, false);
  }

  respond(id: string, accept: boolean, trust: boolean) {
    const inc = this.ins.get(id);
    if (!inc || inc.item.status !== 'waiting') throw 'That offer is no longer waiting';
    const remote = inc.link.remoteId;
    if (accept && trust && !this.isTrusted(remote)) {
      const p = this.peers.get(remote);
      this.trusted.push({ id: remote, name: p?.name ?? inc.item.peerName, os: p?.os ?? 'other', kind: p?.kind ?? 'web' });
      save('trusted', this.trusted);
      inc.item.peerTrusted = true;
    }
    inc.link.send({ t: 'answer', tid: id, accept });
    if (!accept) return this.setStatus(inc.item, 'declined');
    if (inc.item.kind === 'text') return this.setStatus(inc.item, 'done');
    inc.inbox = newInbox(id, inc.item.totalBytes);
    this.setStatus(inc.item, 'active');
  }

  private channel(link: Link, ch: RTCDataChannel) {
    const inc = this.ins.get(ch.label);
    if (!inc || inc.link !== link || inc.item.status !== 'active' || !inc.inbox) return ch.close();
    const { item } = inc;
    const inbox = inc.inbox;
    let lastAck = 0;
    const bad = (why: string) => {
      this.fail(item, why);
      link.send({ t: 'cancel', tid: item.id, why });
      void inbox.abort();
      ch.close();
      this.emit();
    };
    const queue = (job: () => Promise<void>) => {
      inc.chain = inc.chain.then(job).catch((e) => bad(e instanceof Error ? e.message : typeof e === 'string' && e ? e : 'Could not save the file'));
    };
    ch.onmessage = (e) => {
      if (item.status !== 'active' && item.status !== 'paused') return;
      if (typeof e.data === 'string') {
        let m: { t: string; path?: string; size?: number };
        try {
          m = JSON.parse(e.data);
        } catch {
          return bad('The sender sent something broken');
        }
        if (m.t === 'file') {
          const path = String(m.path);
          const size = Number(m.size);
          if (!safePath(path) || !Number.isSafeInteger(size) || size < 0) return bad('The sender sent a bad file name');
          if (inc.left !== 0) return bad('The sender sent too little of a file');
          if (inc.received + size > inc.limit) return bad('The sender sent more than it offered');
          if (++inc.files > item.count) return bad('The sender sent more files than it offered');
          const top = path.split('/')[0];
          if (item.kind === 'file' && path !== inc.offerName) return bad('The sender sent a different file than it offered');
          if (item.kind === 'folder' && (top !== inc.offerName || !path.includes('/'))) return bad('The sender sent a file outside the folder it offered');
          inc.left = size;
          queue(async () => {
            if (inc.sink) inc.saved.push(await inc.sink.close());
            inc.sink = await inbox.file(path, size);
          });
        } else if (m.t === 'end') {
          if (inc.left !== 0) return bad('The sender stopped in the middle of a file');
          queue(async () => {
            if (inc.sink) inc.saved.push(await inc.sink.close());
            inc.sink = undefined;
            inc.where = await inbox.finish();
            this.saved.set(item.id, inc.saved);
            item.doneBytes = item.totalBytes;
            this.setStatus(item, 'done');
            link.send({ t: 'done', tid: item.id });
            if (!inc.where) this.saveToDownloads(item.id);
          });
        }
        return;
      }
      const data = new Uint8Array(e.data as ArrayBuffer);
      if (data.length > inc.left) return bad('The sender sent more than the file’s size');
      inc.left -= data.length;
      inc.received += data.length;
      item.doneBytes = inc.received;
      // A sender that ignores the acknowledgements would fill memory.
      if (inc.received - inc.written > WINDOW + 8 * 1024 * 1024) return bad('The sender did not wait for this device');
      queue(async () => {
        await inc.sink!.write(data);
        inc.written += data.length;
      });
      if (inc.received - lastAck >= ACK_EVERY) {
        lastAck = inc.received;
        const n = inc.received;
        // Acknowledge once written, so a slow disk slows the sender.
        inc.chain = inc.chain.then(() => {
          if (ch.readyState === 'open') ch.send(JSON.stringify({ t: 'ack', n }));
        });
      }
    };
    ch.onclose = () => {
      if (item.status === 'active' || item.status === 'paused') {
        this.fail(item, 'The connection dropped');
        void inbox.abort();
        this.emit();
      }
    };
  }

  /** Saves what arrived to the browser's Downloads: one file as itself,
   *  several as one .zip. */
  saveToDownloads(id: string): boolean {
    const files = this.saved.get(id);
    const item = this.items.find((i) => i.id === id);
    if (!files?.length || !item) return false;
    if (files.length === 1 && item.kind !== 'folder') download(files[0].blob!, files[0].path.split('/').pop()!);
    else download(zip(files), `${item.name || 'One Drop'}.zip`);
    return true;
  }

  whereSaved(id: string): string | null {
    const inc = this.ins.get(id);
    return inc?.where ?? null;
  }

  // --- commands -----------------------------------------------------------------

  private out(id: string) {
    const o = this.outs.get(id);
    if (!o) throw 'No such transfer';
    return o;
  }

  confirm(id: string, ok: boolean) {
    this.out(id).confirmed?.(ok);
  }

  pause(id: string) {
    const o = this.outs.get(id);
    if (o) {
      o.paused = true;
      o.link?.send({ t: 'pause', tid: id });
      return this.setStatus(o.item, 'paused');
    }
    const i = this.ins.get(id);
    if (i) {
      i.link.send({ t: 'pause', tid: id });
      this.setStatus(i.item, 'paused');
    }
  }

  resume(id: string) {
    const o = this.outs.get(id);
    if (o) {
      if (o.item.status !== 'paused') throw 'This transfer cannot be resumed. Send it again.';
      o.paused = false;
      o.link?.send({ t: 'resume', tid: id });
      this.setStatus(o.item, 'active');
      return o.wake?.();
    }
    const i = this.ins.get(id);
    if (i && i.item.status === 'paused') {
      i.link.send({ t: 'resume', tid: id });
      return this.setStatus(i.item, 'active');
    }
    throw 'This transfer cannot be resumed. Ask for it to be sent again.';
  }

  cancel(id: string) {
    const o = this.outs.get(id);
    if (o) {
      const was = o.item.status;
      this.setStatus(o.item, 'cancelled');
      o.link?.send({ t: 'cancel', tid: id });
      o.confirmed?.(false);
      o.answered?.(false);
      o.wake?.();
      o.ch?.close();
      if (was === 'connecting') o.link?.close();
      return;
    }
    const i = this.ins.get(id);
    if (i) {
      const waiting = i.item.status === 'waiting';
      if (waiting) return this.respond(id, false, false);
      i.link.send({ t: 'cancel', tid: id });
      this.setStatus(i.item, 'cancelled');
      void i.inbox?.abort();
    }
  }

  remove(id: string) {
    this.items = this.items.filter((i) => i.id !== id);
    this.saved.delete(id);
    this.persist();
    this.emit();
  }

  clearHistory() {
    const live = ['connecting', 'asking', 'waiting', 'active', 'paused', 'interrupted'];
    for (const i of this.items) if (!live.includes(i.status)) this.saved.delete(i.id);
    this.items = this.items.filter((i) => live.includes(i.status));
    this.persist();
    this.emit();
  }

  untrust(id: string) {
    const raw = id.startsWith(WEB) ? id.slice(WEB.length) : id;
    this.trusted = this.trusted.filter((t) => t.id !== raw);
    save('trusted', this.trusted);
    this.emit();
  }

  /** The app was closed (Android back): browsers stop seeing it too. */
  away = false;

  setAway(away: boolean) {
    if (away === this.away) return;
    this.away = away;
    this.lobby?.setHidden(away || this.settings.visibility === 'hidden');
  }

  setSetting<K extends keyof WebEngine['settings']>(k: K, v: WebEngine['settings'][K]) {
    this.settings[k] = v;
    save(k, v);
    if (k === 'visibility') this.lobby?.setHidden(v === 'hidden' || this.away);
    if (k === 'name') this.lobby?.announce();
    this.emit();
  }

  pairInfo() {
    const link = `${this.app ? SITE : location.origin + location.pathname}#join=${this.code}`;
    const { path, size } = qrPath(link);
    return { qrPath: path, qrSize: size, link, addresses: [showCode(this.code)] };
  }

  get myCode() {
    return showCode(this.code);
  }

  /** Joins another device's code room; resolves with the first device that
   *  answers there. */
  async join(text: string): Promise<string> {
    const code = cleanCode(text);
    if (!code) throw 'That is not a One Drop code. It has 8 letters and numbers, like K7P2-9XQM.';
    if (code === this.code) throw 'That is this device’s own code. Type it on the other device.';
    await this.ready;
    if (!this.supported) throw 'This browser cannot make direct connections.';
    const room = 'code:' + code;
    // Already joined and heard there: that device is the one.
    const there = [...this.peers.values()].find((p) => p.rooms.has(room) && Date.now() - p.seen < PEER_TTL);
    if (there) return WEB + there.id;
    this.joined.add(code);
    const found = new Promise<string>((ok, fail) => {
      this.waitingFor.set(room, ok);
      setTimeout(() => {
        if (this.waitingFor.get(room) !== ok) return;
        this.waitingFor.delete(room);
        fail('No device answered with that code. Check the code, and that One Drop or the website is open there.');
      }, 20_000);
    });
    await this.lobby.setRooms(this.roomKeys());
    return found;
  }

  private tick() {
    let moving = false;
    for (const it of this.items) {
      if (it.status !== 'active') {
        if (it.speed) it.speed = 0;
        continue;
      }
      const last = (it as Item & { _last?: number })._last ?? it.doneBytes;
      const rate = Math.max(0, (it.doneBytes - last) * 2);
      it.speed = it.speed ? it.speed * 0.6 + rate * 0.4 : rate;
      (it as Item & { _last?: number })._last = it.doneBytes;
      moving = true;
    }
    // Devices that went quiet leave the radar.
    const now = Date.now();
    let gone = false;
    for (const [id, p] of this.peers) {
      if (now - p.seen > PEER_TTL) {
        this.peers.delete(id);
        gone = true;
      }
    }
    if (moving || gone) this.emit();
  }
}

/** Reads a dropped folder or files, with their paths. */
export async function filesFromDrop(dt: DataTransfer): Promise<PickedFile[]> {
  const entries = [...dt.items].map((i) => i.webkitGetAsEntry?.()).filter(Boolean) as FileSystemEntry[];
  if (!entries.length) return [...dt.files].map((file) => ({ file, path: file.name }));
  const out: PickedFile[] = [];
  const walk = async (e: FileSystemEntry, prefix: string): Promise<void> => {
    if (e.isFile) {
      const file = await new Promise<File>((ok, fail) => (e as FileSystemFileEntry).file(ok, fail));
      out.push({ file, path: prefix + e.name });
    } else if (e.isDirectory) {
      const reader = (e as FileSystemDirectoryEntry).createReader();
      for (;;) {
        const batch = await new Promise<FileSystemEntry[]>((ok, fail) => reader.readEntries(ok, fail));
        if (!batch.length) break;
        for (const child of batch) await walk(child, prefix + e.name + '/');
      }
    }
  };
  for (const e of entries) await walk(e, '');
  return out;
}

const ELSEWHERE = 'One Drop is open in another tab, so this one stopped. Reload this page to use it here.';

/** Opens the browser's file picker. Must run inside a click. */
export function pickFiles(folder: boolean): Promise<PickedFile[] | null> {
  const input = document.createElement('input');
  input.type = 'file';
  input.multiple = true;
  if (folder) input.webkitdirectory = true;
  input.style.display = 'none';
  document.body.appendChild(input);
  return new Promise((done) => {
    const finish = (v: PickedFile[] | null) => {
      input.remove();
      done(v);
    };
    input.onchange = () => {
      const files = [...(input.files ?? [])];
      finish(files.length ? files.map((file) => ({ file, path: file.webkitRelativePath || file.name })) : null);
    };
    input.addEventListener('cancel', () => finish(null));
    input.click();
  });
}
