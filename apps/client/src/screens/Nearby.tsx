import { useRef, type CSSProperties } from 'react';
import type { Ctx } from '../App';
import { api, onWebsite } from '../api';
import { Icon } from '../icons';
import { deviceIcon, label, model, pct, statusLine, thisDevice } from '../format';
import { usePresence } from '../presence';
import { isLive, type Item, type Peer } from '../types';

/** Places around the radar, in degrees from 3 o'clock, clockwise. */
const ANGLES = [-60, -15, 30, 75, 120, 165, 210, 255];
/** The order places are handed out in, so the first few devices spread out. */
const FILL = [0, 4, 2, 6, 1, 5, 3, 7];
/** Circumference of the progress ring (r = 31). */
const RING = 194.8;

/** Where a place is, in percent of the radar's size. */
function spot(slot: number) {
  const deg = ANGLES[slot];
  const r = slot % 2 === 0 ? 38 : 32;
  const rad = (deg * Math.PI) / 180;
  return { x: 50 + r * Math.cos(rad), y: 50 + r * Math.sin(rad), deg, r };
}

export function Nearby({ ctx }: { ctx: Ctx }) {
  const { snap, sel } = ctx;
  const peers = snap.peers;
  const shown = usePresence(peers, (p) => p.id);
  const live = snap.items.filter(isLive);
  const moving = usePresence(live, (i) => i.id);
  const offer = snap.items.find((i) => i.status === 'waiting');
  const me = snap.me;
  // Phones have no folder picker and nothing to drop.
  const phone = me.kind === 'mobile';
  const blocked = snap.network.localNetworkBlocked;

  // A device keeps its place on the radar for as long as it is around, so
  // nothing jumps when others come and go.
  const slots = useRef(new Map<string, number>()).current;
  const keys = new Set(shown.map((s) => s.key));
  for (const k of [...slots.keys()]) if (!keys.has(k)) slots.delete(k);
  for (const s of shown) {
    if (slots.has(s.key)) continue;
    const taken = new Set(slots.values());
    const free = FILL.find((f) => !taken.has(f));
    if (free !== undefined) slots.set(s.key, free);
  }
  const onRadar = shown.filter((s) => slots.has(s.key));
  const extra = shown.filter((s) => !slots.has(s.key) && !s.leaving);
  const target = sel && slots.has(sel.id) ? spot(slots.get(sel.id)!) : undefined;

  const activeWith = (p: Peer): Item | undefined => live.find((i) => i.peerId === p.id && i.status === 'active');
  const waits = (p: Peer) => live.some((i) => i.peerId === p.id && i.status === 'waiting');
  const pickFiles = (folder: boolean) => {
    if (!sel) return;
    ctx.run(api.pickAndSend(sel.id, folder)).then((id) => {
      if (id) ctx.flash(`Sending to ${sel.name}`);
    });
  };

  return (
    <div className="nearby">
      <section className="card radar-card">
        <div className="row-head" style={{ justifyContent: 'space-between', alignItems: 'baseline' }}>
          <h1>Nearby</h1>
          <p className="muted">
            {peers.length ? 'Pick a device, then send.' : blocked ? 'Local network access is off' : 'Looking on this network…'}
          </p>
        </div>
        <div className="radar">
          <span className="ring r1" aria-hidden="true" />
          <span className="ring r2" aria-hidden="true" />
          <span className="ring r3" aria-hidden="true" />
          {peers.length === 0 && !blocked && (
            <>
              <span className="ring sweep" aria-hidden="true" />
              <span className="ring sweep late" aria-hidden="true" />
            </>
          )}
          {target && (
            <svg className="link-line" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
              <line
                key={sel!.id}
                x1="50"
                y1="50"
                x2={target.x}
                y2={target.y}
                stroke="var(--hi)"
                strokeWidth="2"
                strokeDasharray="6 5"
                vectorEffect="non-scaling-stroke"
              />
            </svg>
          )}
          {onRadar.map(({ item: p, leaving }) => {
            const t = activeWith(p);
            if (!t || leaving) return null;
            const at = spot(slots.get(p.id)!);
            return (
              <span
                key={'flow-' + p.id}
                className={'flow' + (t.dir === 'in' ? ' in' : '')}
                style={{ width: at.r + '%', transform: `rotate(${at.deg}deg)` }}
                aria-hidden="true"
              >
                <i />
                <i />
                <i />
              </span>
            );
          })}
          <div className="you">
            <span className="dot">
              <Icon name={deviceIcon(me)} size={34} stroke={1.6} />
            </span>
            <strong className="ellipsis" style={{ maxWidth: 150 }}>
              You<span className="you-name"> · {snap.settings.name}</span>
            </strong>
            <span className="small subtle">{thisDevice(me.os, me.kind)}</span>
          </div>
          {onRadar.map(({ item: p, leaving }) => {
            const slot = slots.get(p.id)!;
            const at = spot(slot);
            const t = activeWith(p);
            const style = { left: at.x + '%', top: at.y + '%', '--i': FILL.indexOf(slot) } as CSSProperties;
            return (
              <button
                key={p.id}
                className={'peer' + (leaving ? ' out' : '')}
                style={style}
                onClick={() => ctx.pick(p.id)}
                aria-pressed={sel?.id === p.id}
                aria-label={`${p.name}, ${model(p.os, p.kind)}`}
                tabIndex={leaving ? -1 : undefined}
              >
                <span className="peer-body">
                  <span className="ring">
                    <Icon name={deviceIcon(p)} size={24} />
                    {t && (
                      <svg className="prog" viewBox="0 0 70 70" aria-hidden="true">
                        <circle className="track" cx="35" cy="35" r="31" />
                        <circle cx="35" cy="35" r="31" style={{ strokeDashoffset: RING * (1 - pct(t) / 100) }} />
                      </svg>
                    )}
                    {t && <span className="badge">{Math.floor(pct(t))}%</span>}
                    {!t && waits(p) && <span className="badge wait">1</span>}
                  </span>
                  <span className="name ellipsis">{p.name}</span>
                  <span className="model small subtle">{p.manual ? 'Added by address' : model(p.os, p.kind)}</span>
                </span>
              </button>
            );
          })}
          {peers.length === 0 && (
            <p className="looking small swap" key={String(blocked)}>
              {blocked
                ? 'Allow local network access to find devices.'
                : onWebsite
                  ? 'Open this page or One Drop on your other device, on the same Wi‑Fi.'
                  : 'Open One Drop on your other device, on the same Wi‑Fi.'}
            </p>
          )}
        </div>
        {extra.length > 0 && (
          <div className="more-peers">
            {extra.map(({ item: p }) => (
              <button key={p.id} className="chip pop" aria-pressed={sel?.id === p.id} onClick={() => ctx.pick(p.id)}>
                {p.name}
              </button>
            ))}
          </div>
        )}
        <div className="radar-foot">
          <span className="subtle">
            {onWebsite
              ? 'Don’t see a device? Open One Drop or this page on it, on the same Wi‑Fi.'
              : 'Don’t see a device? It needs One Drop open on the same Wi‑Fi.'}
          </span>
          <div className="actions">
            <button className="btn" onClick={() => ctx.open('pair')}>
              {onWebsite ? 'Connect with a code' : 'Connect by address'}
            </button>
          </div>
        </div>
      </section>

      <aside className="side">
        {offer && (
          <section className="offer-banner" key={offer.id}>
            <div style={{ flex: '1 1 auto', minWidth: 0 }}>
              <div style={{ fontWeight: 600 }}>{offer.peerName} wants to send</div>
              <div className="ellipsis" style={{ fontSize: 13, color: 'var(--warn-text)' }}>
                {label(offer)}
              </div>
            </div>
            <button className="btn" onClick={() => ctx.review(offer)}>
              Review
            </button>
          </section>
        )}

        <section className="card">
          {sel ? (
            <>
              <div className="target swap" key={sel.id}>
                <span className="tile accent">
                  <Icon name={deviceIcon(sel)} />
                </span>
                <div style={{ flex: '1 1 auto', minWidth: 0 }}>
                  <h2 className="ellipsis">{sel.name}</h2>
                  <span className="small subtle">
                    {model(sel.os, sel.kind)}
                    {sel.addrs[0] && (
                      <>
                        {' · '}
                        <span className="mono">{sel.addrs[0].replace(/:\d+$/, '')}</span>
                      </>
                    )}
                  </span>
                </div>
                <span className={'trust' + (sel.trusted ? ' yes' : '')}>{sel.trusted ? 'Trusted' : 'New'}</span>
              </div>
              {sel.nameClash && (
                <div className="clash" role="alert">
                  Not the {sel.name} you trust: a new device with the same name. You will see a code to check before
                  anything is sent.
                </div>
              )}
              <button className="dropzone" onClick={() => pickFiles(false)}>
                <strong>{phone ? 'Choose files to send' : 'Drop files or folders here'}</strong>
                <span className="small muted">{phone ? 'Any type, any size' : 'or click to choose · any type, any size'}</span>
              </button>
              <div className={'three' + (phone ? ' two' : '')}>
                <button className="btn primary" onClick={() => pickFiles(false)}>
                  Files
                </button>
                {!phone && (
                  <button className="btn" onClick={() => pickFiles(true)}>
                    Folder
                  </button>
                )}
                <button className="btn" onClick={() => ctx.open('text')}>
                  Text
                </button>
              </div>
            </>
          ) : (
            <>
              <h2>Send something</h2>
              <p className="muted">
                Devices with One Drop open on this Wi‑Fi show up on the radar. Pick one to send files, folders or
                text.
              </p>
            </>
          )}
        </section>

        <section className="card">
          <div className="row-head" style={{ justifyContent: 'space-between' }}>
            <h2>Moving now</h2>
            <button className="link" onClick={() => ctx.go('transfers')}>
              See all
            </button>
          </div>
          {moving.length > 0 && (
            <div className="stack" style={{ '--gap': '12px' } as CSSProperties}>
              {moving.map(({ item: t, key, leaving }) => (
                <div key={key} className={'collapse' + (leaving ? ' leaving' : '')}>
                  <div>
                    <div className="mini">
                      <div className="top-line">
                        <span className="ellipsis" style={{ fontWeight: 500 }}>
                          {label(t)}
                        </span>
                        <span className="small subtle">{Math.floor(pct(t))}%</span>
                      </div>
                      <Bar t={t} />
                      <span className={'state-line' + (t.status === 'interrupted' ? ' warn' : '')}>
                        {(t.dir === 'out' ? 'To ' : 'From ') + t.peerName} · {statusLine(t)}
                      </span>
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
          {moving.length === 0 && <p className="subtle swap">Nothing moving right now.</p>}
        </section>
      </aside>
    </div>
  );
}

/** A progress bar. The fill slides (transform), so the page is not laid out
 *  again on every update. */
export function Bar({ t, thick }: { t: Item; thick?: boolean }) {
  const p = t.status === 'done' ? 100 : pct(t);
  const cls = 'bar' + (thick ? ' thick' : '') + (t.status === 'active' ? ' live' : t.status === 'done' ? '' : ' held');
  return (
    <div className={cls}>
      <div style={{ transform: `translateX(${(p - 100).toFixed(2)}%)` }} />
    </div>
  );
}
