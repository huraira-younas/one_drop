// One WebRTC connection to another device: a control channel for offers and
// answers, plus one data channel per transfer. Negotiation follows the
// "perfect negotiation" pattern, so both sides may start at once.
//
// Before anything is offered, each side proves its id: it signs both DTLS
// fingerprints with its identity key (see identity.ts). The 6-digit code
// people compare comes from the same fingerprints, so a device in the middle
// shows a different code on each screen.

import { proofText, sign, verify, type Identity } from './identity';
import { STUN, type Lobby, type Signal } from './lobby';
import { b64, sha256Hex } from './util';

export type Ctl =
  | { t: 'id'; spki: string; sig: string }
  | { t: 'offer'; tid: string; kind: 'file' | 'files' | 'folder' | 'text'; name: string; count: number; total: number; text?: string }
  | { t: 'answer'; tid: string; accept: boolean }
  | { t: 'cancel'; tid: string; why?: string }
  | { t: 'pause'; tid: string }
  | { t: 'resume'; tid: string }
  | { t: 'done'; tid: string }
  /** The sender is comparing the code now: show it on this screen too. */
  | { t: 'check' };

const UNPROVEN_MS = 30_000;

const fingerprints = (sdp: string | undefined) =>
  [...(sdp ?? '').matchAll(/^a=fingerprint:(\S+ \S+)/gm)].map((m) => m[1].toLowerCase());

export class Link {
  readonly pc: RTCPeerConnection;
  private ctl: RTCDataChannel | null = null;
  private makingOffer = false;
  private ignoreOffer = false;
  private proven: Promise<void>;
  private settle!: { ok: () => void; fail: (e: Error) => void };
  verified = false;
  /** The 6-digit code both screens show, once connected. */
  code: string | null = null;
  closed = false;

  constructor(
    private me: Identity,
    readonly remoteId: string,
    private lobby: Lobby,
    private on: {
      message: (link: Link, msg: Ctl) => void;
      channel: (link: Link, ch: RTCDataChannel) => void;
      closed: (link: Link) => void;
    },
  ) {
    this.proven = new Promise((ok, fail) => (this.settle = { ok, fail }));
    this.proven.catch(() => {});
    this.pc = new RTCPeerConnection({ iceServers: [{ urls: STUN }] });
    this.pc.onicecandidate = (e) => this.lobby.signal(remoteId, { ice: e.candidate ? e.candidate.toJSON() : null });
    this.pc.onnegotiationneeded = async () => {
      try {
        this.makingOffer = true;
        await this.pc.setLocalDescription();
        this.lobby.signal(remoteId, { sdp: this.pc.localDescription!.toJSON() });
      } catch {
        // Superseded by the other side's offer; perfect negotiation recovers.
      } finally {
        this.makingOffer = false;
      }
    };
    this.pc.ondatachannel = (e) => this.adopt(e.channel);
    this.pc.onconnectionstatechange = () => {
      const s = this.pc.connectionState;
      if (s === 'failed' || s === 'closed') this.close(new Error('The connection dropped'));
    };
    // A connection that never proves who is on the other end is dropped, so
    // half-made ones (a lost signal, or someone pretending) do not pile up.
    setTimeout(() => {
      if (!this.verified) this.close(new Error('Could not reach that device. Is it still open?'));
    }, UNPROVEN_MS);
  }

  /** Lower id is "polite": it gives way when both sides offer at once. */
  private get polite() {
    return this.me.id < this.remoteId;
  }

  /** Opens the control channel; the other side gets it as a new channel. */
  start() {
    if (!this.ctl) this.adopt(this.pc.createDataChannel('ctl'));
  }

  async signal(data: Signal) {
    if (this.closed) return;
    try {
      if ('sdp' in data) {
        const offer = data.sdp.type === 'offer';
        // Channels added later need no new negotiation, so an offer after
        // the proof could only swap the connection's keys under it.
        if (offer && this.verified) return;
        const collision = offer && (this.makingOffer || this.pc.signalingState !== 'stable');
        this.ignoreOffer = !this.polite && collision;
        if (this.ignoreOffer) return;
        await this.pc.setRemoteDescription(data.sdp);
        if (offer) {
          await this.pc.setLocalDescription();
          this.lobby.signal(this.remoteId, { sdp: this.pc.localDescription!.toJSON() });
        }
      } else if (data.ice) {
        try {
          await this.pc.addIceCandidate(data.ice);
        } catch (e) {
          if (!this.ignoreOffer) throw e;
        }
      }
    } catch {
      // A stale or broken signal; the connection times out on its own.
    }
  }

  private adopt(ch: RTCDataChannel) {
    ch.binaryType = 'arraybuffer';
    if (ch.label !== 'ctl') return this.on.channel(this, ch);
    ch.onmessage = (e) => {
      if (typeof e.data !== 'string' || e.data.length > 64 * 1024) return;
      let msg: Ctl;
      try {
        msg = JSON.parse(e.data);
      } catch {
        return;
      }
      if (!msg || typeof msg !== 'object') return;
      if (msg.t === 'id') void this.check(msg);
      else if (this.verified) this.on.message(this, msg);
    };
    ch.onclose = () => {
      if (this.ctl === ch) this.close(new Error('The connection dropped'));
    };
    const opened = () => {
      if (!this.ctl || this.ctl.readyState !== 'open') this.ctl = ch;
      void this.prove(ch);
    };
    if (ch.readyState === 'open') opened();
    else ch.onopen = opened;
  }

  private fps() {
    return [...fingerprints(this.pc.localDescription?.sdp), ...fingerprints(this.pc.remoteDescription?.sdp)];
  }

  private async prove(ch: RTCDataChannel) {
    const sig = await sign(this.me, proofText(this.fps(), this.me.id, this.remoteId));
    if (ch.readyState === 'open') ch.send(JSON.stringify({ t: 'id', spki: b64(this.me.spki), sig }));
  }

  private async check(msg: Extract<Ctl, { t: 'id' }>) {
    if (this.verified) return;
    const fps = this.fps();
    if (typeof msg.spki !== 'string' || typeof msg.sig !== 'string') return;
    const id = await verify(msg.spki, msg.sig, proofText(fps, this.remoteId, this.me.id));
    if (id !== this.remoteId) return this.close(new Error('That device could not prove who it is'));
    const n = parseInt(sha256Hex(`onedrop-web-code-v1\n${[...fps].sort().join('\n')}\n${[this.me.id, this.remoteId].sort().join('\n')}`).slice(0, 12), 16);
    const code = String(n % 1_000_000).padStart(6, '0');
    this.code = code.slice(0, 3) + ' ' + code.slice(3);
    this.verified = true;
    this.settle.ok();
  }

  /** Waits until the other side has proven its id. */
  ready(timeoutMs = 25_000): Promise<void> {
    this.start();
    const timer = new Promise<void>((_, fail) =>
      setTimeout(() => {
        const err = new Error('Could not reach that device. Is it still open?');
        // Closed, so the next try starts a fresh connection.
        if (!this.verified) this.close(err);
        fail(err);
      }, timeoutMs),
    );
    return Promise.race([this.proven, timer]);
  }

  send(msg: Ctl) {
    if (this.ctl?.readyState === 'open') this.ctl.send(JSON.stringify(msg));
  }

  channel(label: string): RTCDataChannel {
    const ch = this.pc.createDataChannel(label);
    ch.binaryType = 'arraybuffer';
    return ch;
  }

  close(err?: Error) {
    if (this.closed) return;
    this.closed = true;
    this.settle.fail(err ?? new Error('Closed'));
    try {
      this.pc.close();
    } catch {
      // Already closed.
    }
    this.on.closed(this);
  }
}
