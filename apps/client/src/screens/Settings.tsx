import { useEffect, useState } from 'react';
import type { Ctx } from '../App';
import { api } from '../api';
import { Icon } from '../icons';
import { deviceIcon, model } from '../format';
import { progressText } from '../updates';
import type { Appearance, DeviceKind, Os, Visibility } from '../types';

export function Settings({ ctx }: { ctx: Ctx }) {
  const { snap, run } = ctx;
  const s = snap.settings;
  const [name, setName] = useState(s.name);
  useEffect(() => setName(s.name), [s.name]);
  const saveName = () => {
    if (name.trim() !== s.name) run(api.setName(name), 'Name saved');
  };
  const phone = snap.me.kind === 'mobile';

  const radio = <T extends string>(group: string, value: T, current: T, text: string, set: (v: T) => Promise<void>) => (
    <label className="choice">
      <input type="radio" name={group} checked={current === value} onChange={() => run(set(value))} />
      {text}
    </label>
  );

  return (
    <section className="narrower settings">
      <h1>Settings</h1>

      <div className="card">
        <h2>This device</h2>
        <label className="field">
          Name other devices see
          <input
            className="input"
            value={name}
            maxLength={40}
            onChange={(e) => setName(e.target.value)}
            onBlur={saveName}
            onKeyDown={(e) => e.key === 'Enter' && (e.target as HTMLInputElement).blur()}
          />
        </label>
        <div className="kv">
          <span>Address</span>
          <span className="mono selectable">{snap.me.addresses.join(', ') || 'Not listening yet'}</span>
        </div>
        <div className="kv">
          <span>Fingerprint</span>
          <span className="mono selectable">{snap.me.fingerprint}</span>
        </div>
      </div>

      <div className="card">
        <h2>Appearance</h2>
        {radio<Appearance>('theme', 'system', s.appearance, phone ? 'Match the phone' : 'Match the system', api.setAppearance)}
        {radio<Appearance>('theme', 'light', s.appearance, 'Light', api.setAppearance)}
        {radio<Appearance>('theme', 'dark', s.appearance, 'Dark', api.setAppearance)}
      </div>

      <div className="card">
        <h2>Who can find this {phone ? 'phone' : 'device'}</h2>
        {radio<Visibility>('vis', 'everyone', s.visibility, 'Everyone on this Wi‑Fi', api.setVisibility)}
        {radio<Visibility>('vis', 'trusted', s.visibility, 'Only trusted devices (others are declined)', api.setVisibility)}
        {radio<Visibility>('vis', 'hidden', s.visibility, 'Nobody (hidden; connect by address)', api.setVisibility)}
      </div>

      <div className="card">
        <h2>Receiving</h2>
        <label className="choice">
          <input type="checkbox" checked={s.autoAccept} onChange={() => run(api.setAutoAccept(!s.autoAccept))} />
          Accept from trusted devices without asking
        </label>
        <div className="row-head">
          <span style={{ flex: '1 1 auto', minWidth: 0 }} className="muted">
            Save files to{' '}
            <strong className="selectable" style={{ color: 'var(--text)', fontWeight: 600, wordBreak: 'break-all' }}>
              {s.saveDir}
            </strong>
          </span>
          {!phone && (
            <button className="btn md" onClick={() => run(api.chooseSaveDir())}>
              Change
            </button>
          )}
        </div>
      </div>

      <div className="card" style={{ gap: 4 }}>
        <h2 style={{ marginBottom: 6 }}>Trusted devices</h2>
        {s.trusted.map((d) => (
          <div className="trusted-row" key={d.id}>
            <span style={{ color: 'var(--text2)', display: 'grid' }}>
              <Icon name={deviceIcon({ os: d.os as Os, kind: d.kind as DeviceKind })} size={20} />
            </span>
            <span style={{ flex: '1 1 auto', minWidth: 0 }} className="ellipsis">
              <strong style={{ fontWeight: 600 }}>{d.name}</strong>{' '}
              <span className="subtle">· {model(d.os as Os, d.kind)}</span>
            </span>
            <button className="btn sm danger" onClick={() => run(api.untrust(d.id))}>
              Remove
            </button>
          </div>
        ))}
        {s.trusted.length === 0 && <p className="subtle">No trusted devices. Every transfer will ask first.</p>}
      </div>

      {ctx.updates.supported && <UpdatesCard ctx={ctx} />}

      <p className="foot">
        One Drop {snap.me.version} · files go straight between devices, never through a server
      </p>
    </section>
  );
}

function UpdatesCard({ ctx }: { ctx: Ctx }) {
  const { snap, run, updates: u } = ctx;
  let status = `You have One Drop ${snap.me.version}.`;
  if (u.checking) status = 'Checking for a new version…';
  else if (u.progress) status = `Downloading ${u.info?.version ?? 'the update'}: ${progressText(u.progress)}`;
  else if (u.info) status = `One Drop ${u.info.version} is available. You have ${u.info.current}.`;
  else if (u.upToDate) status = `You have the newest version, ${snap.me.version}.`;
  return (
    <div className="card">
      <h2>Updates</h2>
      <label className="choice">
        <input
          type="checkbox"
          checked={snap.settings.checkUpdates}
          onChange={() => run(api.setCheckUpdates(!snap.settings.checkUpdates))}
        />
        Check for new versions automatically
      </label>
      <div className="row-head">
        <span style={{ flex: '1 1 auto', minWidth: 0 }} className="muted" role="status">
          {status}
        </span>
        {u.info && !u.progress ? (
          <button className="btn md primary" onClick={u.install}>
            Install and restart
          </button>
        ) : (
          <button className="btn md" onClick={() => u.check(true)} disabled={u.checking || !!u.progress}>
            Check now
          </button>
        )}
      </div>
      <p className="subtle">
        Only asks GitHub which version is newest. Updates are signed, and nothing is installed until you choose to.
      </p>
    </div>
  );
}
