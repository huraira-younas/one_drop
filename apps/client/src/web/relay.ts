// Signaling over public Nostr relays. A static site on GitHub Pages has no
// server of its own, so devices find each other through a few public relays:
// short-lived ("ephemeral") events that relays pass on and do not keep. Each
// event is tagged with a room's topic (a hash of the room's secret) and its
// content is encrypted with a key from that secret, so relays and other rooms
// see only noise. Only signaling goes this way; files go directly between
// the devices over WebRTC.

import { schnorr } from '@noble/curves/secp256k1.js';
import { hex, sha256Hex } from './util';

/** Relays that pass ephemeral events from anyone. Several at once, so one
 *  being down or slow does not matter. Keep in step with the app's CSP. */
export const RELAYS = [
  'wss://nos.lol',
  'wss://relay.primal.net',
  'wss://nostr.mom',
  'wss://relay.snort.social',
  'wss://relay.nostr.net',
];

/** Ephemeral event kind (20000-29999): relays forward it and do not store it. */
const KIND = 21050;

interface NostrEvent {
  id: string;
  pubkey: string;
  created_at: number;
  kind: number;
  tags: string[][];
  content: string;
  sig: string;
}

type Handler = (topic: string, content: string) => void;

class Relay {
  ws: WebSocket | null = null;
  open = false;
  private wait = 1000;
  private timer = 0;
  private closed = false;
  constructor(
    readonly url: string,
    private hub: Relays,
  ) {
    this.connect();
  }
  private connect() {
    if (this.closed) return;
    let ws: WebSocket;
    try {
      ws = new WebSocket(this.url);
    } catch {
      return this.retry();
    }
    this.ws = ws;
    ws.onopen = () => {
      this.open = true;
      this.wait = 1000;
      this.hub.subscribe(this);
      this.hub.flush(this);
      this.hub.changed();
    };
    ws.onmessage = (m) => this.hub.message(m.data);
    ws.onclose = () => {
      const was = this.open;
      this.open = false;
      this.ws = null;
      if (was) this.hub.changed();
      this.retry();
    };
    ws.onerror = () => ws.close();
  }
  private retry() {
    if (this.closed) return;
    window.clearTimeout(this.timer);
    this.timer = window.setTimeout(() => this.connect(), this.wait);
    this.wait = Math.min(this.wait * 2, 30_000);
  }
  send(msg: unknown) {
    if (this.open && this.ws?.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify(msg));
  }
  close() {
    this.closed = true;
    window.clearTimeout(this.timer);
    this.ws?.close();
  }
}

export class Relays {
  private relays: Relay[];
  private topics: string[] = [];
  private seen = new Set<string>();
  private sub = 'od' + Math.random().toString(36).slice(2, 8);
  private secret = schnorr.utils.randomSecretKey();
  private pubkey = hex(schnorr.getPublicKey(this.secret));
  /** Events sent while no relay was open, re-sent when one opens. */
  private backlog: { at: number; ev: NostrEvent }[] = [];

  constructor(
    private onEvent: Handler,
    private onStatus: () => void,
    urls = RELAYS,
  ) {
    this.relays = urls.map((u) => new Relay(u, this));
  }

  get connected() {
    return this.relays.filter((r) => r.open).length;
  }

  setTopics(topics: string[]) {
    const next = [...new Set(topics)].sort();
    if (next.join() === this.topics.join()) return;
    this.topics = next;
    for (const r of this.relays) this.subscribe(r);
  }

  subscribe(r: Relay) {
    r.send(['CLOSE', this.sub]);
    if (this.topics.length) {
      r.send(['REQ', this.sub, { kinds: [KIND], '#x': this.topics, since: Math.floor(Date.now() / 1000) - 20 }]);
    }
  }

  publish(topic: string, content: string) {
    const created_at = Math.floor(Date.now() / 1000);
    const tags = [['x', topic]];
    const id = sha256Hex(JSON.stringify([0, this.pubkey, created_at, KIND, tags, content]));
    const sig = hex(schnorr.sign(Uint8Array.from(id.match(/../g)!, (h) => parseInt(h, 16)), this.secret));
    const ev: NostrEvent = { id, pubkey: this.pubkey, created_at, kind: KIND, tags, content, sig };
    this.seen.add(id);
    if (!this.connected) {
      this.backlog.push({ at: Date.now(), ev });
      if (this.backlog.length > 50) this.backlog.shift();
    }
    for (const r of this.relays) r.send(['EVENT', ev]);
  }

  flush(r: Relay) {
    const fresh = this.backlog.filter((b) => Date.now() - b.at < 15_000);
    this.backlog = [];
    for (const b of fresh) r.send(['EVENT', b.ev]);
  }

  message(data: unknown) {
    if (typeof data !== 'string' || data.length > 256 * 1024) return;
    let msg: unknown;
    try {
      msg = JSON.parse(data);
    } catch {
      return;
    }
    if (!Array.isArray(msg) || msg[0] !== 'EVENT' || msg[1] !== this.sub) return;
    const ev = msg[2] as NostrEvent;
    if (!ev || typeof ev.id !== 'string' || typeof ev.content !== 'string' || ev.kind !== KIND) return;
    if (this.seen.has(ev.id)) return;
    // The id is the hash of the event, so one relay cannot send a changed
    // copy under a real event's id and have the real one dropped as seen.
    if (!Array.isArray(ev.tags) || sha256Hex(JSON.stringify([0, ev.pubkey, ev.created_at, ev.kind, ev.tags, ev.content])) !== ev.id) return;
    this.seen.add(ev.id);
    if (this.seen.size > 4000) this.seen = new Set([...this.seen].slice(-2000));
    // Our own events come back from every relay.
    if (ev.pubkey === this.pubkey) return;
    const topic = ev.tags?.find((t) => t[0] === 'x')?.[1];
    if (topic && this.topics.includes(topic)) this.onEvent(topic, ev.content);
  }

  changed() {
    this.onStatus();
  }

  close() {
    for (const r of this.relays) r.close();
  }
}
