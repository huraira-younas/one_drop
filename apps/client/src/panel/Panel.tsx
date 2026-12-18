// Quick Drop: drop files on a device to send them, without the main window.

import { useCallback, useEffect, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react';
import { Icon, Logo } from '../icons';
import { deviceIcon, label, model, pct, sentLine, sizeLabel, statusLine } from '../format';
import { isLive, type Item, type Peer, type Snapshot } from '../types';
import { bridge, type Drag } from './bridge';

/** How long a device shows its tick after something was sent to it. */
const SENT_MS = 1800;
/** After a drop, moving the mouse off the panel closes it this soon. */
const AWAY_MS = 600;

const errText = (e: unknown) => (typeof e === 'string' ? e : e instanceof Error ? e.message : 'Something went wrong');

function useSystemDark() {
  const [dark, setDark] = useState(() => matchMedia('(prefers-color-scheme: dark)').matches);
  useEffect(() => {
    const m = matchMedia('(prefers-color-scheme: dark)');
    const on = () => setDark(m.matches);
    m.addEventListener('change', on);
    return () => m.removeEventListener('change', on);
  }, []);
  return dark;
}

export function Panel() {
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [sent, setSent] = useState<Record<string, number>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [writing, setWriting] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [note, setNote] = useState<{ msg: string; bad: boolean; key: number } | null>(null);
  const dropped = useRef(0);
  const awayTimer = useRef<number | undefined>(undefined);

  useEffect(() => bridge.subscribe(setSnap), []);
  // Each time it opens, it starts fresh. It is not drawn again: it shows
  // at once what it showed last, and the latest arrives in a moment.
  useEffect(
    () =>
      bridge.onShown(() => {
        setBusy(null);
        setOver(null);
        setDragging(false);
        dropped.current = 0;
        window.clearTimeout(awayTimer.current);
      }),
    [],
  );

  // The app's theme, or the system's.
  const sysDark = useSystemDark();
  const appearance = snap?.settings.appearance ?? 'system';
  const dark = appearance === 'system' ? sysDark : appearance === 'dark';
  useEffect(() => {
    document.documentElement.dataset.theme = dark ? 'dark' : 'light';
  }, [dark]);

  const peers = snap?.peers ?? [];
  const peersRef = useRef(peers);
  peersRef.current = peers;

  const say = useCallback((msg: string, bad = false) => setNote({ msg, bad, key: Date.now() }), []);
  useEffect(() => {
    if (!note) return;
    const t = window.setTimeout(() => setNote(null), note.bad ? 5000 : 2600);
    return () => window.clearTimeout(t);
  }, [note]);

  const markSent = useCallback((ids: string[]) => {
    const at = Date.now();
    setSent((s) => ({ ...s, ...Object.fromEntries(ids.map((id) => [id, at])) }));
    window.setTimeout(
      () =>
        setSent((s) => {
          const next = { ...s };
          for (const id of ids) if (next[id] === at) delete next[id];
          return next;
        }),
      SENT_MS,
    );
  }, []);

  const send = useCallback(
    async (peer: Peer, batch: Parameters<typeof bridge.send>[1]) => {
      setBusy(peer.id);
      try {
        const r = await bridge.send([peer.id], batch);
        if (!r) return false;
        const failed = r.find((x) => x.error);
        if (failed) say(failed.error!, true);
        else {
          markSent([peer.id]);
          say(sentLine(r, peersRef.current));
        }
        return !failed;
      } catch (e) {
        say(errText(e), true);
        return false;
      } finally {
        setBusy(null);
      }
    },
    [markSent, say],
  );

  // Files dragged over the panel: the device under the pointer lights up.
  useEffect(
    () =>
      bridge.onDrag((d: Drag) => {
        if (d.type === 'leave') {
          setDragging(false);
          setOver(null);
          return;
        }
        const el = document.elementFromPoint(d.x, d.y)?.closest<HTMLElement>('[data-peer]');
        const list = peersRef.current;
        const id = el?.dataset.peer ?? (list.length === 1 ? list[0].id : null);
        if (d.type === 'over') {
          setDragging(true);
          setOver(id);
          return;
        }
        setDragging(false);
        setOver(null);
        const peer = list.find((p) => p.id === id);
        if (!peer) return say(list.length ? 'Drop the files on a device' : 'No devices nearby yet', true);
        dropped.current = Date.now();
        void send(peer, { paths: d.paths });
      }),
    [say, send],
  );

  // Escape closes the panel; so does moving the mouse away after a drop.
  useEffect(() => {
    const key = (e: globalThis.KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented) bridge.hide();
    };
    const leave = () => {
      if (Date.now() - dropped.current > 30_000) return;
      awayTimer.current = window.setTimeout(() => {
        dropped.current = 0;
        bridge.hide();
      }, AWAY_MS);
    };
    const enter = () => window.clearTimeout(awayTimer.current);
    window.addEventListener('keydown', key);
    document.documentElement.addEventListener('mouseleave', leave);
    document.documentElement.addEventListener('mouseenter', enter);
    return () => {
      window.removeEventListener('keydown', key);
      document.documentElement.removeEventListener('mouseleave', leave);
      document.documentElement.removeEventListener('mouseenter', enter);
    };
  }, []);

  if (!snap) {
    return (
      <div className="qd">
        <header className="qd-head">
          <Logo size={26} />
          <span className="qd-title">Quick Drop</span>
        </header>
        <div className="qd-empty">
          <Radar />
          <p className="qd-muted">Starting…</p>
        </div>
      </div>
    );
  }

  const offers = snap.items.filter((i) => i.dir === 'in' && i.status === 'waiting');
  const live = snap.items.filter((i) => isLive(i) && i.status !== 'waiting');
  const vis = snap.settings.visibility;
  const visLabel = { everyone: 'Visible', trusted: 'Trusted only', hidden: 'Hidden' }[vis];

  const sendText = async (peer: Peer) => {
    const t = text.trim();
    if (!t) return;
    if (await send(peer, { text: t })) {
      setText('');
      setWriting(null);
    }
  };
  const textKeys = (e: KeyboardEvent<HTMLTextAreaElement>, peer: Peer) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void sendText(peer);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      setWriting(null);
    }
  };

  return (
    <div className={'qd' + (dragging ? ' dragging' : '')}>
      <header className="qd-head">
        <Logo size={26} />
        <span className="qd-title">Quick Drop</span>
        <span className="qd-grow" />
        <button
          className={'qd-vis' + (vis === 'hidden' ? ' off' : '')}
          onClick={() =>
            void bridge.setVisibility(vis === 'hidden' ? 'everyone' : 'hidden').catch((e) => say(errText(e), true))
          }
          title={vis === 'hidden' ? 'Hidden: click to be visible' : 'Visible: click to hide this device'}
        >
          <i />
          {visLabel}
        </button>
        <button className="qd-icon" onClick={bridge.openMain} title="Open One Drop" aria-label="Open One Drop">
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M14 4h6v6M20 4l-8 8M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4" />
          </svg>
        </button>
      </header>

      <div className="qd-body">
        {offers.map((item) => (
          <Offer key={item.id} item={item} say={say} />
        ))}

        <div className="qd-label">
          <span>{dragging ? 'Drop on a device' : 'Drop files on a device'}</span>
          {peers.length > 0 && <span className="qd-count">{peers.length}</span>}
        </div>

        {peers.length === 0 ? (
          <div className="qd-empty">
            <Radar />
            <p>Looking for devices…</p>
            <p className="qd-muted">Open One Drop on your other devices on this Wi‑Fi.</p>
          </div>
        ) : (
          <ul className="qd-peers">
            {peers.map((p, i) => (
              <li key={p.id} style={{ '--i': i } as CSSProperties}>
                <div
                  className={
                    'qd-peer' +
                    (over === p.id ? ' over' : '') +
                    (sent[p.id] ? ' sent' : '') +
                    (writing === p.id ? ' open' : '')
                  }
                  data-peer={p.id}
                >
                  <button
                    className="qd-peer-main"
                    disabled={busy === p.id}
                    onClick={() => void send(p, { pick: { folder: false, native: true } })}
                    title={`Choose files to send to ${p.name}`}
                  >
                    <span className="qd-tile">
                      <span className="qd-tile-icon" key={sent[p.id] ? 'sent' : 'icon'}>
                        {sent[p.id] ? <Check /> : <Icon name={deviceIcon(p)} size={20} />}
                      </span>
                    </span>
                    <span className="qd-peer-text">
                      <span className="qd-name">{p.name}</span>
                      <span className="qd-sub">
                        {over === p.id
                          ? 'Release to send'
                          : busy === p.id
                            ? 'Sending…'
                            : sent[p.id]
                              ? 'Sent'
                              : model(p.os, p.kind) + (p.trusted ? ' · Trusted' : '')}
                      </span>
                    </span>
                  </button>
                  <button
                    className="qd-mini"
                    onClick={() => {
                      setWriting(writing === p.id ? null : p.id);
                      setText('');
                    }}
                    title={`Send text to ${p.name}`}
                    aria-label={`Send text to ${p.name}`}
                    aria-expanded={writing === p.id}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      <path d="M4 5.5A2.5 2.5 0 0 1 6.5 3h11A2.5 2.5 0 0 1 20 5.5v8a2.5 2.5 0 0 1-2.5 2.5H10l-4.5 4v-4A1.5 1.5 0 0 1 4 14.5z" />
                      <path d="M8.5 8h7M8.5 11.5h4.5" />
                    </svg>
                  </button>
                </div>
                {writing === p.id && (
                  <div className="qd-compose">
                    <textarea
                      autoFocus
                      rows={2}
                      value={text}
                      placeholder={`Text or a link for ${p.name}`}
                      onChange={(e) => setText(e.target.value)}
                      onKeyDown={(e) => textKeys(e, p)}
                    />
                    <button className="qd-send" disabled={!text.trim() || busy === p.id} onClick={() => void sendText(p)}>
                      Send
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )}

        {live.length > 0 && (
          <>
            <div className="qd-label">
              <span>Moving now</span>
              <span className="qd-count">{live.length}</span>
            </div>
            <ul className="qd-live">
              {live.slice(0, 3).map((item) => (
                <Live key={item.id} item={item} />
              ))}
              {live.length > 3 && (
                <li>
                  <button className="qd-more" onClick={bridge.openMain}>
                    {live.length - 3} more in One Drop
                  </button>
                </li>
              )}
            </ul>
          </>
        )}
      </div>

      <footer className="qd-foot">
        <span className="qd-me">
          <i className={vis === 'hidden' ? 'off' : ''} />
          {snap.settings.name}
        </span>
        <button className="qd-open" onClick={bridge.openMain}>
          Open One Drop
        </button>
      </footer>

      {note && (
        <div className={'qd-note' + (note.bad ? ' bad' : '')} key={note.key} role="status">
          {note.msg}
        </div>
      )}
      {dragging && !peers.length && <div className="qd-drop-hint">No devices nearby yet</div>}
    </div>
  );
}

function Offer({ item, say }: { item: Item; say: (msg: string, bad?: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  const answer = async (accept: boolean) => {
    setBusy(true);
    try {
      await bridge.respond(item.id, accept);
    } catch (e) {
      say(errText(e), true);
      setBusy(false);
    }
  };
  return (
    <div className="qd-offer">
      <div className="qd-offer-top">
        <span className="qd-tile accent">
          <Icon name={item.kind === 'text' ? 'text' : item.kind === 'folder' ? 'folder' : item.kind === 'files' ? 'files' : 'file'} size={18} />
        </span>
        <span className="qd-peer-text">
          <span className="qd-name">{item.peerName} wants to send</span>
          <span className="qd-sub">
            {label(item)} · {sizeLabel(item)}
          </span>
        </span>
      </div>
      {!item.peerTrusted && item.code && (
        <p className="qd-code">
          New device: check that it shows <b className="mono">{item.code}</b>
        </p>
      )}
      <div className="qd-offer-actions">
        <button className="qd-btn" disabled={busy} onClick={() => void answer(false)}>
          Decline
        </button>
        <button className="qd-btn primary" disabled={busy} onClick={() => void answer(true)}>
          Accept
        </button>
      </div>
    </div>
  );
}

function Live({ item }: { item: Item }) {
  const p = pct(item);
  return (
    <li className="qd-item">
      <span className="qd-dir" aria-hidden="true">
        {item.dir === 'out' ? '↑' : '↓'}
      </span>
      <span className="qd-peer-text">
        <span className="qd-name ellipsis">{label(item)}</span>
        <span className="qd-sub ellipsis">
          {item.dir === 'out' ? 'To ' : 'From '}
          {item.peerName} · {statusLine(item)}
        </span>
        <span className="qd-bar">
          <span style={{ transform: `scaleX(${p / 100})` }} />
        </span>
      </span>
      {(item.status === 'active' || item.status === 'paused' || item.status === 'connecting' || item.status === 'asking') && (
        <button className="qd-x" onClick={() => void bridge.cancel(item.id)} title="Cancel" aria-label={`Cancel ${item.name}`}>
          <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" aria-hidden="true">
            <path d="M6 6l12 12M18 6L6 18" />
          </svg>
        </button>
      )}
    </li>
  );
}

function Check() {
  return (
    <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M5 12.5l4.5 4.5L19 7.5" />
    </svg>
  );
}

function Radar() {
  return (
    <span className="qd-radar" aria-hidden="true">
      <i />
      <i />
      <Logo size={30} />
    </span>
  );
}
