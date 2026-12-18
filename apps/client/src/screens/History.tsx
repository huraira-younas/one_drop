import { useState } from 'react';
import type { Ctx } from '../App';
import { api, inTauri } from '../api';
import { Icon } from '../icons';
import { bytes, label, statusLine, when } from '../format';
import { usePresence } from '../presence';
import { isLive, type Item } from '../types';

type Filter = 'all' | 'sent' | 'received';

export function History({ ctx }: { ctx: Ctx }) {
  const [filter, setFilter] = useState<Filter>('all');
  const done = ctx.snap.items.filter((i) => !isLive(i));
  const shown = done.filter((i) => filter === 'all' || (filter === 'sent' ? i.dir === 'out' : i.dir === 'in'));
  const rows = usePresence(shown, (i) => i.id, 300);
  return (
    <section className="narrow">
      <div className="row-head">
        <h1 style={{ flex: '1 1 auto' }}>History</h1>
        <button className="btn md" disabled={done.length === 0} onClick={() => ctx.run(api.clearHistory())}>
          Clear history
        </button>
      </div>
      <div className="chips" role="group" aria-label="Show">
        {(['all', 'sent', 'received'] as Filter[]).map((f) => (
          <button key={f} className="chip" aria-pressed={filter === f} onClick={() => setFilter(f)}>
            {f[0].toUpperCase() + f.slice(1)}
          </button>
        ))}
      </div>
      <div className="list">
        {rows.map(({ item: h, key, leaving }) => (
          <div key={key} className={'collapse' + (leaving ? ' leaving' : '')}>
            <div>
              <Row ctx={ctx} h={h} />
            </div>
          </div>
        ))}
        {rows.length === 0 && (
          <p className="subtle swap" style={{ padding: '24px 0', textAlign: 'center' }}>
            Nothing here yet.
          </p>
        )}
      </div>
    </section>
  );
}

function Row({ ctx, h }: { ctx: Ctx; h: Item }) {
  const { run } = ctx;
  // Computers can open and show files. Android can open a received file in
  // another app; it has no folder view, and iOS keeps files in the Files app.
  // The website saves to the browser's downloads instead.
  const files = inTauri && ctx.snap.me.kind !== 'mobile';
  const opens = files || (inTauri && ctx.snap.me.os === 'android');
  const out = h.dir === 'out';
  const ok = h.status === 'done';
  const size = h.kind === 'text' ? 'Text' : bytes(h.totalBytes);
  const icon = h.kind === 'text' ? 'text' : h.kind;
  return (
    <div className="hrow">
      <span className="round">
        <Icon name={icon} size={18} />
      </span>
      <div className="what">
        <div className="ellipsis" style={{ fontWeight: 500 }}>
          {label(h)}
        </div>
        <div className="small subtle ellipsis">
          {size} · {out ? 'to' : 'from'} {h.peerName} · {when(h.at)}
          {!ok && <span className={h.status === 'failed' ? 'bad' : ''}> · {statusLine(h)}</span>}
        </div>
      </div>
      {ok && h.kind === 'text' && (
        <button className="btn sm" onClick={() => run(api.copyText(h.id), 'Copied')}>
          Copy
        </button>
      )}
      {opens && ok && !out && h.kind === 'file' && (
        <button
          className="btn sm"
          onClick={async () => {
            if ((await run(api.open(h.id))) === false) {
              ctx.flash('This kind of file can run code, so it is shown in its folder. Open it there if you trust it.');
            }
          }}
        >
          Open
        </button>
      )}
      {!inTauri && ok && !out && h.kind !== 'text' && (
        <button className="btn sm" onClick={() => run(api.open(h.id))}>
          Save
        </button>
      )}
      {files && ok && h.kind !== 'text' && (
        <button className="btn sm" onClick={() => run(api.reveal(h.id))}>
          Show
        </button>
      )}
      {out && h.status === 'failed' && (
        <button className="btn sm" onClick={() => run(api.resume(h.id))}>
          Try again
        </button>
      )}
      <button className="x" aria-label={`Remove ${h.name} from history`} title="Remove" onClick={() => run(api.remove(h.id))}>
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
          <path d="M6 6l12 12M18 6L6 18" />
        </svg>
      </button>
    </div>
  );
}
