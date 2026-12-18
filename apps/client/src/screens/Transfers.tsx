import type { Ctx } from '../App';
import { api } from '../api';
import { Icon } from '../icons';
import { bytes, label, pct, sizeLabel, speed, statusLine } from '../format';
import { usePresence } from '../presence';
import { isLive, type Item } from '../types';
import { Bar } from './Nearby';

export function Transfers({ ctx }: { ctx: Ctx }) {
  const live = ctx.snap.items.filter(isLive);
  const rows = usePresence(live, (i) => i.id);
  return (
    <section className="narrow">
      <div className="row-head">
        <div style={{ flex: '1 1 auto' }}>
          <h1>Transfers</h1>
          <p className="muted">Everything in progress, waiting or paused.</p>
        </div>
        <button className="btn primary" onClick={() => ctx.go('nearby')}>
          Send something
        </button>
      </div>
      {rows.length > 0 && (
        <div className="stack">
          {rows.map(({ item: t, key, leaving }) => (
            <div key={key} className={'collapse' + (leaving ? ' leaving' : '')}>
              <div>
                <Transfer ctx={ctx} t={t} />
              </div>
            </div>
          ))}
        </div>
      )}
      {rows.length === 0 && (
        <div className="empty swap">Nothing in progress. Finished transfers are in History.</div>
      )}
    </section>
  );
}

function Transfer({ ctx, t }: { ctx: Ctx; t: Item }) {
  const { run } = ctx;
  const out = t.dir === 'out';
  const showBar = ['active', 'paused', 'interrupted'].includes(t.status);
  const icon = t.kind === 'text' ? 'text' : t.kind;
  return (
    <article className="transfer">
      <div className="head">
        <span className="tile">
          <Icon name={icon} />
        </span>
        <div className="what">
          <div className="ellipsis" style={{ fontWeight: 600 }}>
            {label(t)}
          </div>
          <div style={{ fontSize: 13 }} className="subtle">
            {(out ? 'To ' : 'From ') + t.peerName} · {sizeLabel(t)}
          </div>
        </div>
        <div className="actions">
          {t.status === 'waiting' && (
            <>
              <button className="btn md" onClick={() => run(api.respond(t.id, false, false))}>
                Decline
              </button>
              <button className="btn md primary" onClick={() => ctx.review(t)}>
                Review
              </button>
            </>
          )}
          {out && t.status === 'active' && (
            <button className="btn md" onClick={() => run(api.pause(t.id))}>
              Pause
            </button>
          )}
          {out && ['paused', 'interrupted'].includes(t.status) && (
            <button className="btn md primary" onClick={() => run(api.resume(t.id))}>
              Resume
            </button>
          )}
          {!out && t.status === 'interrupted' ? (
            <button className="btn md" onClick={() => run(api.remove(t.id))}>
              Dismiss
            </button>
          ) : (
            t.status !== 'waiting' && (
              <button className="btn md danger" onClick={() => run(api.cancel(t.id))}>
                Cancel
              </button>
            )
          )}
        </div>
      </div>
      {showBar && (
        <>
          <Bar t={t} thick />
          <div className="figures">
            <span>
              {bytes(t.doneBytes)} of {bytes(t.totalBytes)}
              {t.resumedBytes > 0 && ` · ${bytes(t.resumedBytes)} resumed`}
            </span>
            <span>
              {t.status === 'active' ? speed(t.speed) : '–'} · {Math.floor(pct(t))}%
            </span>
          </div>
        </>
      )}
      <span className={'state-line' + (t.status === 'interrupted' ? ' warn' : '')} style={{ fontSize: 13 }}>
        {statusLine(t)}
      </span>
    </article>
  );
}
