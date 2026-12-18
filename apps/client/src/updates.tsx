// Desktop updates: a quiet check now and then (if the user keeps it on), a
// banner when a new version is out, and the same state for Settings.

import { useCallback, useEffect, useRef, useState } from 'react';
import { inTauri, api, onUpdateProgress } from './api';
import { bytes } from './format';
import type { Snapshot, UpdateInfo, UpdateProgress } from './types';

/** First check a little after start, so it never slows the launch. */
const FIRST_CHECK_MS = 10_000;
const CHECK_EVERY_MS = 12 * 60 * 60 * 1000;

export interface Updates {
  /** False on phones: they update through the store or a new APK. */
  supported: boolean;
  info: UpdateInfo | null;
  checking: boolean;
  /** Set while the update downloads. */
  progress: UpdateProgress | null;
  /** The last check found nothing newer. */
  upToDate: boolean;
  /** Looks for a new version now; says what it found when `manual`. */
  check: (manual: boolean) => Promise<void>;
  install: () => Promise<void>;
  /** Hides the banner until the next version. */
  later: () => void;
  releaseNotes: () => void;
  bannerShown: boolean;
}

export function useUpdates(
  snap: Snapshot | null,
  run: <T>(p: Promise<T>, ok?: string) => Promise<T | undefined>,
): Updates {
  const supported = inTauri && snap?.me.kind === 'desktop';
  const auto = supported && (snap?.settings.checkUpdates ?? false);
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [upToDate, setUpToDate] = useState(false);
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [hidden, setHidden] = useState<string | null>(null);
  const busy = useRef(false);

  const check = useCallback(
    async (manual: boolean) => {
      if (busy.current) return;
      busy.current = true;
      setChecking(true);
      try {
        // Background checks fail quietly; the user did not ask.
        const found = manual ? await run(api.checkUpdate()) : await api.checkUpdate().catch(() => undefined);
        if (found === undefined) return;
        setInfo(found);
        setUpToDate(found === null);
      } finally {
        busy.current = false;
        setChecking(false);
      }
    },
    [run],
  );

  // The timers follow only the setting; a new `check` must not restart them.
  const checkRef = useRef(check);
  checkRef.current = check;
  useEffect(() => {
    if (!auto) return;
    const first = window.setTimeout(() => checkRef.current(false), FIRST_CHECK_MS);
    const every = window.setInterval(() => checkRef.current(false), CHECK_EVERY_MS);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(every);
    };
  }, [auto]);

  useEffect(() => onUpdateProgress(setProgress), []);

  const install = useCallback(async () => {
    setProgress({ done: 0, total: null });
    // On success the app restarts, so only a failure comes back.
    await run(api.installUpdate());
    setProgress(null);
  }, [run]);

  return {
    supported,
    info,
    checking,
    progress,
    upToDate,
    check,
    install,
    later: () => setHidden(info?.version ?? null),
    releaseNotes: () => void run(api.openReleaseNotes()),
    bannerShown: supported && info !== null && hidden !== info.version,
  };
}

/** Download progress as a short line: "4.2 MB of 11 MB". */
export function progressText(p: UpdateProgress): string {
  if (!p.total) return p.done ? `${bytes(p.done)} downloaded` : 'Starting the download…';
  return `${bytes(p.done)} of ${bytes(p.total)}`;
}

export function UpdateBanner({ u }: { u: Updates }) {
  if (!u.info) return null;
  const p = u.progress;
  const share = p?.total ? Math.min(100, (p.done / p.total) * 100) : 0;
  return (
    <section className="net-banner update rise" role="status">
      <span className="tile" aria-hidden="true">
        <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <path d="M12 3v12M7 10l5 5 5-5M5 21h14" />
        </svg>
      </span>
      <div className="net-text">
        <strong>One Drop {u.info.version} is available</strong>
        {p ? (
          <>
            <p>{progressText(p)}. One Drop restarts when it is done.</p>
            <div className="bar live update-bar">
              <div style={{ transform: `translateX(${(share - 100).toFixed(2)}%)` }} />
            </div>
          </>
        ) : (
          <p>
            You have {u.info.current}. The update installs in a few seconds and One Drop restarts.
{' '}
            <button className="link inline" onClick={u.releaseNotes}>
              What’s new
            </button>
          </p>
        )}
      </div>
      {!p && (
        <span className="update-actions">
          <button className="btn md ghost" onClick={u.later}>
            Later
          </button>
          <button className="btn md primary" onClick={u.install}>
            Install and restart
          </button>
        </span>
      )}
    </section>
  );
}
