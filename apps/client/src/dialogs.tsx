import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { Ctx } from './App';
import { api, inTauri, onWebsite, webPairInfo } from './api';
import { SITE } from './web/engine';
import { Icon } from './icons';
import { ScanOverlay, scanQr } from './scan';
import { deviceIcon, label, names, sentLine, sizeLabel } from './format';
import type { Item, PairInfo, Pairing, Peer, Shared } from './types';

/** A modal: a centred card on desktop, a bottom sheet on phones. Escape or
 *  a click outside closes it. It animates out first; `close` runs after.
 *  `children` gets `dismiss`, the way to close it from inside. */
function Dialog({
  title,
  close,
  wide,
  gone,
  children,
}: {
  title: string;
  close: () => void;
  wide?: boolean;
  /** Close now: what it was about is over. */
  gone?: boolean;
  children: (dismiss: () => void) => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [out, setOut] = useState(false);
  const closeRef = useRef(close);
  closeRef.current = close;
  const dismiss = useCallback(() => setOut(true), []);

  useEffect(() => {
    if (gone) dismiss();
  }, [gone, dismiss]);

  // Closes when the exit animation ends, or soon anyway if it never runs.
  useEffect(() => {
    if (!out) return;
    const t = window.setTimeout(() => closeRef.current(), 450);
    return () => window.clearTimeout(t);
  }, [out]);

  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const first = ref.current?.querySelector<HTMLElement>('textarea, input, button.primary, button');
    first?.focus({ preventScroll: true });
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && dismiss();
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      prev?.focus?.({ preventScroll: true });
    };
  }, [dismiss]);

  return (
    <div
      className={'overlay' + (out ? ' out' : '')}
      onMouseDown={(e) => e.target === e.currentTarget && dismiss()}
      onAnimationEnd={(e) => out && e.target === e.currentTarget && closeRef.current()}
    >
      <div ref={ref} className={'dialog' + (wide ? ' wide' : '')} role="dialog" aria-modal="true" aria-label={title}>
        <span className="grab" aria-hidden="true" />
        {children(dismiss)}
      </div>
    </div>
  );
}

export function OfferDialog({ ctx, item, close }: { ctx: Ctx; item: Item; close: () => void }) {
  const [trust, setTrust] = useState(false);
  const [answered, setAnswered] = useState(false);
  const icon = item.kind === 'text' ? 'text' : item.kind;
  return (
    <Dialog title="Incoming" close={close} gone={!answered && item.status !== 'waiting'}>
      {(dismiss) => {
        const answer = (accept: boolean) => {
          setAnswered(true);
          ctx.run(api.respond(item.id, accept, accept && trust));
          dismiss();
        };
        return (
          <>
      <h2>{item.peerName} wants to send you</h2>
      {item.nameClash ? (
        <div className="clash" role="alert">
          This is not the {item.peerName} you trust. It is a new device using the same name. Only accept if you
          expected it.
        </div>
      ) : (
        <div className="sender-id">
          <span className={'trust' + (item.peerTrusted ? ' yes' : '')}>{item.peerTrusted ? 'Trusted' : 'New device'}</span>
          {item.peerFingerprint && <span className="mono subtle">{item.peerFingerprint}</span>}
        </div>
      )}
      <div className="offer-what">
        <span className="tile">
          <Icon name={icon} />
        </span>
        <div style={{ minWidth: 0 }}>
          <div style={{ fontWeight: 600, overflowWrap: 'anywhere' }}>{label(item)}</div>
          <div className="subtle" style={{ fontSize: 13 }}>
            {sizeLabel(item)}
          </div>
        </div>
      </div>
      {item.code && (
        <div className="code-box">
          <div className="hint">{item.peerName} should show the same code</div>
          <div className="code">{item.code}</div>
        </div>
      )}
      {!item.nameClash && !item.peerTrusted && (
        <label className="choice" style={{ color: 'var(--text2)' }}>
          <input type="checkbox" checked={trust} onChange={() => setTrust(!trust)} />
          Always accept from {item.peerName}
        </label>
      )}
      <div className="two">
        <button className="btn" style={{ borderColor: 'var(--line-strong)' }} onClick={() => answer(false)}>
          Decline
        </button>
        <button className="btn primary" onClick={() => answer(true)}>
          Accept
        </button>
      </div>
      <button className="btn ghost sm" onClick={dismiss}>
        Decide later
      </button>
          </>
        );
      }}
    </Dialog>
  );
}

/** Before anything goes to a device not checked before: the user compares
 *  the code on both screens. */
export function ConfirmDialog({ ctx, item, close }: { ctx: Ctx; item: Item; close: () => void }) {
  const [answered, setAnswered] = useState(false);
  const answeredRef = useRef(false);
  // Closing it without an answer (Escape, a click outside) stops the send:
  // the question cannot be left open behind the window.
  const closeAndStop = () => {
    if (!answeredRef.current) api.confirmCode(item.id, false).catch(() => {});
    close();
  };
  return (
    <Dialog title="Check the code" close={closeAndStop} gone={!answered && !item.confirm}>
      {(dismiss) => {
        const answer = (ok: boolean) => {
          answeredRef.current = true;
          setAnswered(true);
          ctx.run(api.confirmCode(item.id, ok));
          dismiss();
        };
        return (
          <>
      <h2>Is this {item.peerName}?</h2>
      <p className="muted">
        {item.peerName} shows a code now. Send only if it is the same as this one. You check each device once.
      </p>
      {item.code && (
        <div className="code-box">
          <div className="hint">Code for {item.peerName}</div>
          <div className="code">{item.code}</div>
        </div>
      )}
      <div className="two">
        <button className="btn" style={{ borderColor: 'var(--line-strong)' }} onClick={() => answer(false)}>
          It’s different
        </button>
        <button className="btn primary" onClick={() => answer(true)}>
          Same code, send
        </button>
      </div>
          </>
        );
      }}
    </Dialog>
  );
}

/** Someone is sending to this device and comparing codes first. */
export function PairingDialog({ pairing, gone, close }: { pairing: Pairing; gone: boolean; close: () => void }) {
  return (
    <Dialog title="Connecting" close={close} gone={gone}>
      {(dismiss) => (
        <>
      <h2>{pairing.peerName} is connecting</h2>
      <p className="muted">Their screen shows a code. It must be the same as this one before they send.</p>
      <div className="code-box">
        <div className="hint">Code for {pairing.peerName}</div>
        <div className="code">{pairing.code}</div>
      </div>
      <button className="btn" onClick={dismiss}>
        OK
      </button>
        </>
      )}
    </Dialog>
  );
}

/** Something shared from another app: pick the device to send it to. */
export function ShareDialog({ ctx, shared, close }: { ctx: Ctx; shared: Shared; close: () => void }) {
  // Rows never move under a finger: devices keep the order they appeared
  // in, new ones go last, and one that leaves stays as a disabled row.
  const [rows, setRows] = useState<Peer[]>(ctx.snap.peers);
  useEffect(() => {
    setRows((prev) => {
      const live = new Map(ctx.snap.peers.map((p) => [p.id, p]));
      const kept = prev.map((p) => live.get(p.id) ?? p);
      const added = ctx.snap.peers.filter((p) => !prev.some((q) => q.id === p.id));
      return [...kept, ...added];
    });
  }, [ctx.snap.peers]);
  const here = (p: Peer) => ctx.snap.peers.some((q) => q.id === p.id);
  // Nothing is picked at first: the share came from outside One Drop (another
  // app, a file manager, a command line), so the user picks every device.
  const [chosen, setChosen] = useState<string[]>([]);
  const targets = rows.filter((p) => here(p) && chosen.includes(p.id));
  const flip = (id: string) => setChosen((c) => (c.includes(id) ? c.filter((x) => x !== id) : [...c, id]));
  return (
    <Dialog title="Send" close={close}>
      {(dismiss) => {
        const send = async () => {
          if (!targets.length) return;
          const sent = await ctx.run(api.send(targets.map((p) => p.id), { shared: shared.id }));
          if (sent) {
            ctx.flash(sentLine(sent, ctx.snap.peers));
            dismiss();
          }
        };
        return (
          <>
      <h2 className="ellipsis">Send {shared.label}</h2>
      {shared.lines.length > 0 && (
        <p className="muted share-what" key={shared.id}>
          {shared.lines.length > 1 ? shared.lines.join(' · ') : shared.lines[0]}
        </p>
      )}
      <div className="share-list">
        {rows.map((p) => (
          <button
            key={p.id}
            className="btn share-peer"
            disabled={!here(p)}
            aria-pressed={here(p) && chosen.includes(p.id)}
            onClick={() => flip(p.id)}
          >
            <Icon name={deviceIcon(p)} size={20} />
            <span className="ellipsis">{p.name}</span>
            {!here(p) ? <span className="muted share-gone">Left</span> : <span className="tick" aria-hidden="true" />}
          </button>
        ))}
        <p className="muted share-looking">
          {rows.length ? 'Looking for more devices…' : 'Looking for devices on this Wi‑Fi. Open One Drop on the other device.'}
        </p>
      </div>
      <button className="btn primary" disabled={!targets.length} onClick={send}>
        {targets.length ? `Send to ${names(targets)}` : 'Pick one or more devices'}
      </button>
      <button className="btn" onClick={() => ctx.open('pair')}>
        Connect by address or QR code
      </button>
      <button className="btn ghost sm" onClick={dismiss}>
        Cancel
      </button>
          </>
        );
      }}
    </Dialog>
  );
}

export function TextDialog({ ctx, peers, close }: { ctx: Ctx; peers: Peer[]; close: () => void }) {
  const [text, setText] = useState('');
  // The devices it was opened for, even if the radar changes meanwhile.
  const [to] = useState(peers);
  return (
    <Dialog title="Send text" close={close} wide>
      {(dismiss) => {
        const send = async () => {
          if (!text.trim()) return;
          const sent = await ctx.run(api.send(to.map((p) => p.id), { text }));
          if (sent) {
            ctx.flash(sentLine(sent, to, 'Text sent to'));
            dismiss();
          }
        };
        return (
          <>
      <h2 className="ellipsis">Send text to {names(to)}</h2>
      <label className="field">
        Text, a link or a note
        <textarea
          className="input"
          rows={4}
          value={text}
          placeholder="Meeting at 5, Room 3"
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && send()}
        />
      </label>
      <div className="actions" style={{ justifyContent: 'flex-end' }}>
        <button className="btn" onClick={dismiss}>
          Cancel
        </button>
        <button className="btn primary" disabled={!text.trim()} onClick={send}>
          Send
        </button>
      </div>
          </>
        );
      }}
    </Dialog>
  );
}

export function PairDialog({ ctx, close }: { ctx: Ctx; close: () => void }) {
  const [info, setInfo] = useState<PairInfo | null>(null);
  const [address, setAddress] = useState('');
  const [scanning, setScanning] = useState(false);
  const [busy, setBusy] = useState(false);
  const phone = ctx.snap.me.kind === 'mobile';
  // The app also has a code for browsers on the One Drop website.
  const browser = useMemo(() => webPairInfo(), []);
  useEffect(() => {
    ctx.run(api.pairInfo()).then((i) => i && setInfo(i));
  }, []);
  const size = info?.qrSize ?? 21;
  const site = SITE.replace(/^https:\/\//, '').replace(/\/$/, '');
  return (
    <Dialog title={onWebsite ? 'Connect with a code' : 'Connect a device'} close={close}>
      {(dismiss) => {
        const added = (id: string, what: string) => {
          ctx.pick(id);
          ctx.flash(`Found ${what}. Send something to connect.`);
          dismiss();
        };
        const connect = async () => {
          setBusy(true);
          const id = await ctx.run(api.addAddress(address));
          setBusy(false);
          if (id) added(id, onWebsite ? 'the device' : address.trim());
        };
        const scan = async () => {
          const result = await scanQr(() => setScanning(true));
          setScanning(false);
          if (!result) return;
          if ('error' in result) return ctx.flash(result.error);
          const text = result.text;
          if (!text.startsWith('onedrop://') && !text.includes('#join=')) return ctx.flash('That QR code is not from One Drop.');
          setBusy(true);
          const id = await ctx.run(api.addAddress(text));
          setBusy(false);
          if (id) added(id, 'the device');
        };
        return (
          <>
      {scanning && <ScanOverlay />}
      <h2>{onWebsite ? 'Connect with a code' : 'Connect a device'}</h2>
      {phone && inTauri && (
        <button className="btn primary" onClick={scan}>
          Scan a QR code
        </button>
      )}
      {info && (
        <svg className="qr swap" role="img" aria-label={onWebsite ? 'QR code that opens this page with this device’s code' : 'QR code with this device’s address'} viewBox={`-2 -2 ${size + 4} ${size + 4}`} width="196" height="196" shapeRendering="crispEdges">
          <rect x="-2" y="-2" width={size + 4} height={size + 4} fill="#FFFFFF" />
          <path d={info.qrPath} fill="#0F172A" />
        </svg>
      )}
      {onWebsite ? (
        <p className="muted" style={{ textAlign: 'center' }}>
          Scan this with the other device’s camera, or open <span className="mono">{site}</span> there and type this
          code:{' '}
          <span className="mono selectable" style={{ color: 'var(--text)', fontWeight: 600 }}>
            {info?.addresses[0] ?? '…'}
          </span>
        </p>
      ) : (
        <p className="muted" style={{ textAlign: 'center' }}>
          {phone ? 'Another phone can scan this code to connect.' : 'Scan this code with One Drop on a phone to connect.'} On a
          computer, type this device’s address there:{' '}
          <span className="mono selectable" style={{ color: 'var(--text)' }}>
            {info?.addresses.join(', ') || '…'}
          </span>
        </p>
      )}
      {browser && (
        <p className="muted small" style={{ textAlign: 'center' }}>
          No app there? Open <span className="mono">{site}</span> in a browser and type{' '}
          <span className="mono selectable" style={{ color: 'var(--text)', fontWeight: 600 }}>
            {browser.code}
          </span>
        </p>
      )}
      <label className="field">
        {onWebsite ? 'Or type the other device’s code' : 'Or type the other device’s address or code'}
        <span className="actions">
          <input
            className="input mono"
            style={{ flex: '1 1 auto' }}
            placeholder={onWebsite ? 'K7P2-9XQM' : '192.168.1.50'}
            autoCapitalize="characters"
            autoCorrect="off"
            spellCheck={false}
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            onKeyDown={(e) => e.key === 'Enter' && !busy && connect()}
          />
          <button className="btn primary" disabled={!address.trim() || busy} onClick={connect}>
            {busy ? 'Looking…' : 'Connect'}
          </button>
        </span>
      </label>
      <button className="btn ghost sm" onClick={dismiss}>
        Close
      </button>
          </>
        );
      }}
    </Dialog>
  );
}
