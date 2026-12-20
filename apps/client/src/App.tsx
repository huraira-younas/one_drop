import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react';
import { api, inTauri, onFileDrag, onState } from './api';
import { hideSplash } from './splash';
import { cancelScan } from './scan';
import { Logo, Moon, Sun, TabIcons } from './icons';
import { names, sentLine, thisDevice } from './format';
import { usePresence } from './presence';
import { Nearby } from './screens/Nearby';
import { Transfers } from './screens/Transfers';
import { History } from './screens/History';
import { Settings } from './screens/Settings';
import { ConfirmDialog, OfferDialog, PairDialog, PairingDialog, ShareDialog, TextDialog } from './dialogs';
import { UpdateBanner, useUpdates, type Updates } from './updates';
import { isLive, type Item, type Pairing, type Peer, type Snapshot } from './types';

/** The Android app, where the system back button needs handling. */
const onAndroid = inTauri && /Android/i.test(navigator.userAgent);

export type Tab = 'nearby' | 'transfers' | 'history' | 'settings';
export type Sheet = null | 'text' | 'pair';

/** What every screen gets. */
export interface Ctx {
  snap: Snapshot;
  /** The first picked device. */
  sel: Peer | null;
  /** Every picked device; sends go to all of them. */
  sels: Peer[];
  /** Picks only this device. */
  pick: (id: string) => void;
  /** Adds the device to the picked ones, or takes it out. */
  toggle: (id: string) => void;
  go: (tab: Tab) => void;
  open: (sheet: Sheet) => void;
  review: (item: Item) => void;
  /** Runs an engine call; shows its error, or `ok` when given. */
  run: <T>(p: Promise<T>, ok?: string) => Promise<T | undefined>;
  flash: (msg: string) => void;
  updates: Updates;
}

const TABS: { id: Tab; label: string }[] = [
  { id: 'nearby', label: 'Nearby' },
  { id: 'transfers', label: 'Transfers' },
  { id: 'history', label: 'History' },
  { id: 'settings', label: 'Settings' },
];

const reducedMotion = () => matchMedia('(prefers-reduced-motion: reduce)').matches;

/** The pill behind the current section in the header slides to it. */
function NavPills({ tab, go, liveCount }: { tab: Tab; go: (t: Tab) => void; liveCount: number }) {
  const ref = useRef<HTMLElement>(null);
  const [box, setBox] = useState<{ x: number; y: number; w: number; h: number } | null>(null);
  const [ready, setReady] = useState(false);
  useLayoutEffect(() => {
    const nav = ref.current;
    if (!nav) return;
    const measure = () => {
      const b = nav.querySelector<HTMLElement>('[aria-current="page"]');
      if (b) setBox({ x: b.offsetLeft, y: b.offsetTop, w: b.offsetWidth, h: b.offsetHeight });
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(nav);
    document.fonts?.ready.then(measure);
    return () => ro.disconnect();
  }, [tab, liveCount]);
  // Slide only once it has a place: no slide in from the corner at start.
  useEffect(() => {
    if (box && !ready) requestAnimationFrame(() => setReady(true));
  }, [box, ready]);
  return (
    <nav className="nav" aria-label="Sections" ref={ref}>
      {box && (
        <span
          className={'nav-pill' + (ready ? ' ready' : '')}
          style={{ width: box.w, height: box.h, transform: `translate(${box.x}px, ${box.y}px)` }}
          aria-hidden="true"
        />
      )}
      {TABS.map((t) => (
        <button key={t.id} onClick={() => go(t.id)} aria-current={tab === t.id ? 'page' : undefined}>
          {t.label}
          {t.id === 'transfers' && liveCount > 0 && (
            <span className="count pop" key={liveCount}>
              {liveCount}
            </span>
          )}
        </button>
      ))}
    </nav>
  );
}

/** macOS keeps One Drop off the local network until the user allows it.
 *  Goes away by itself once they do. */
function NetworkBlocked({ ctx }: { ctx: Ctx }) {
  const me = ctx.snap.me;
  const device = thisDevice(me.os, me.kind).replace(/^This/, 'this');
  const open = async () => {
    await ctx.run(api.openNetworkSettings());
    ctx.flash('Choose Local Network there, then turn on One Drop.');
  };
  return (
    <section className="net-banner rise" role="alert">
      <span className="tile" aria-hidden="true">
        <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <path d="M2 8.8a15 15 0 0 1 6.2-3.4M12.6 5A15 15 0 0 1 22 8.8M5 12.3a10.5 10.5 0 0 1 4-2.3M15.6 10.4A10.5 10.5 0 0 1 19 12.3M8.5 15.8a5.5 5.5 0 0 1 7 0M12 19.5h.01M3 3l18 18" />
        </svg>
      </span>
      <div className="net-text">
        <strong>One Drop can’t reach this network</strong>
        <p>
          macOS is blocking local network access, so nearby devices can’t see {device} and it can’t see them. Turn on
          One Drop in Privacy &amp; Security › Local Network.
        </p>
      </div>
      <button className="btn" onClick={open}>
        Open Settings
      </button>
    </section>
  );
}

/** Keeps dialogs above the on-screen keyboard. iOS shrinks only the visual
 *  viewport when the keyboard opens, not the page, so `--keyboard` says how
 *  much of the page's bottom it covers. Zero everywhere else. */
function useKeyboardInset() {
  useEffect(() => {
    const vv = window.visualViewport;
    if (!vv) return;
    const root = document.documentElement;
    const update = () => {
      // Pinch zoom also shrinks the visual viewport; that is not a keyboard.
      const zoomed = Math.abs(vv.scale - 1) > 0.01;
      const covered = zoomed ? 0 : Math.max(0, window.innerHeight - vv.height - vv.offsetTop);
      root.style.setProperty('--keyboard', `${Math.round(covered)}px`);
    };
    update();
    vv.addEventListener('resize', update);
    vv.addEventListener('scroll', update);
    return () => {
      vv.removeEventListener('resize', update);
      vv.removeEventListener('scroll', update);
    };
  }, []);
}

function useSystemDark(): boolean {
  const query = '(prefers-color-scheme: dark)';
  const [dark, setDark] = useState(() => matchMedia(query).matches);
  useEffect(() => {
    const mq = matchMedia(query);
    const on = () => setDark(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return dark;
}

export function App() {
  const [snap, setSnap] = useState<Snapshot | null>(null);
  // `tab` is where the user is going; `shown` is the page on screen. They
  // differ for a moment while the old page fades out.
  const [tab, setTab] = useState<Tab>('nearby');
  const [shown, setShown] = useState<Tab>('nearby');
  const scrollRef = useRef<HTMLDivElement>(null);
  const [selIds, setSelIds] = useState<string[]>([]);
  const pickOne = useCallback((id: string) => setSelIds([id]), []);
  const [sheet, setSheet] = useState<Sheet>(null);
  const [reviewId, setReviewId] = useState<string | null>(null);
  const [toast, setToast] = useState<{ msg: string; id: number; out: boolean } | null>(null);
  const [dragging, setDragging] = useState(false);
  const toastTimers = useRef<number[]>([]);
  const lastReview = useRef<Item | null>(null);
  const seenOffers = useRef(new Set<string>());
  const sysDark = useSystemDark();
  useKeyboardInset();

  useEffect(() => {
    const stop = onState(setSnap);
    api.getState().then(setSnap).catch(() => {});
    return stop;
  }, []);

  const flash = useCallback((msg: string) => {
    toastTimers.current.forEach((t) => window.clearTimeout(t));
    const id = Date.now();
    setToast({ msg, id, out: false });
    toastTimers.current = [
      window.setTimeout(() => setToast((t) => (t?.id === id ? { ...t, out: true } : t)), 3400),
      window.setTimeout(() => setToast((t) => (t?.id === id ? null : t)), 3700),
    ];
  }, []);

  // An onedrop:// link (the camera app read another device's QR code):
  // pick that device, once per link, even after a reload.
  const link = snap?.openedLink;
  useEffect(() => {
    if (!link || sessionStorage.getItem('onedrop.link') === String(link.id)) return;
    sessionStorage.setItem('onedrop.link', String(link.id));
    if (link.peerId) {
      setSelIds([link.peerId]);
      setTab('nearby');
      flash('Found the device. Send something to connect.');
    } else if (link.error) flash(link.error);
  }, [link, flash]);

  // Android's back button closes a dialog, then goes back to Nearby, then
  // leaves the app. Closed that way, the app stops showing on other
  // devices until it is on screen again.
  const onBack = useRef(() => {});
  onBack.current = () => {
    if (document.documentElement.classList.contains('scanning')) {
      void cancelScan();
    } else if (document.querySelector('.overlay:not(.out)')) {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    } else if (tab !== 'nearby') {
      setTab('nearby');
    } else {
      void api.leaveApp();
    }
  };
  useEffect(() => {
    if (!onAndroid) return;
    let stop: (() => void) | undefined;
    let gone = false;
    void import('@tauri-apps/api/app').then(({ onBackButtonPress }) =>
      onBackButtonPress(() => onBack.current()).then((l) => {
        if (gone) void l.unregister();
        else stop = () => void l.unregister();
      }),
    );
    const visible = () => {
      if (document.visibilityState === 'visible') void api.backOnScreen().catch(() => {});
    };
    visible();
    document.addEventListener('visibilitychange', visible);
    return () => {
      gone = true;
      stop?.();
      document.removeEventListener('visibilitychange', visible);
    };
  }, []);

  // The old page fades out, then the new one fades in from the top.
  useEffect(() => {
    if (tab === shown) return;
    const t = window.setTimeout(
      () => {
        setShown(tab);
        scrollRef.current?.scrollTo({ top: 0, behavior: 'instant' });
      },
      reducedMotion() ? 0 : 130,
    );
    return () => window.clearTimeout(t);
  }, [tab, shown]);

  const run = useCallback(
    async <T,>(p: Promise<T>, ok?: string): Promise<T | undefined> => {
      try {
        const out = await p;
        if (ok) flash(ok);
        return out;
      } catch (err) {
        flash(typeof err === 'string' ? err : err instanceof Error ? err.message : 'Something went wrong');
        return undefined;
      }
    },
    [flash],
  );

  // Theme: the user's choice, or the system's.
  // A theme change cross-fades where the web view can (one snapshot, cheap).
  const appearance = snap?.settings.appearance ?? 'system';
  const dark = appearance === 'system' ? sysDark : appearance === 'dark';
  const themed = useRef(false);
  const loaded = snap !== null;
  useEffect(() => {
    const theme = dark ? 'dark' : 'light';
    const root = document.documentElement;
    // No cross-fade for the theme the app starts with.
    const animate = themed.current && !reducedMotion() && typeof document.startViewTransition === 'function';
    if (loaded) themed.current = true;
    if (root.dataset.theme === theme) return;
    const apply = () => {
      root.dataset.theme = theme;
    };
    if (animate) document.startViewTransition(apply);
    else apply();
  }, [dark, loaded]);

  useEffect(() => {
    if (loaded) hideSplash();
  }, [loaded]);

  // The picked devices that are still around. Until the user picks one,
  // the first device found; once they have, never another one in place of
  // devices that left.
  const peers = snap?.peers ?? [];
  const picked = selIds.map((id) => peers.find((p) => p.id === id)).filter((p): p is Peer => !!p);
  const sels = selIds.length ? picked : peers.slice(0, 1);
  const sel = sels[0] ?? null;
  const toggle = useCallback(
    (id: string) =>
      setSelIds((ids) => {
        // Start from what is shown as picked (maybe the first device).
        const now = ids.filter((x) => peers.some((p) => p.id === x));
        const base = ids.length ? now : peers.slice(0, 1).map((p) => p.id);
        if (!base.includes(id)) return [...base, id];
        // At least one stays picked.
        return base.length > 1 ? base.filter((x) => x !== id) : base;
      }),
    [peers],
  );

  // A new incoming offer opens its dialog, unless another dialog is up.
  const waiting = useMemo(() => (snap?.items ?? []).filter((i) => i.status === 'waiting'), [snap]);
  useEffect(() => {
    const fresh = waiting.find((i) => !seenOffers.current.has(i.id));
    waiting.forEach((i) => seenOffers.current.add(i.id));
    if (fresh && !sheet && !reviewId) setReviewId(fresh.id);
  }, [waiting, sheet, reviewId]);
  // The dialog keeps the offer it opened with, so it can animate out after
  // the offer is answered (or withdrawn).
  const found = (snap?.items ?? []).find((i) => i.id === reviewId) ?? null;
  if (found) lastReview.current = found;
  const reviewing = reviewId ? (found ?? lastReview.current) : null;

  // Sending to a device for the first time: compare the code first.
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const asking = useMemo(() => (snap?.items ?? []).filter((i) => i.dir === 'out' && i.confirm), [snap]);
  useEffect(() => {
    if (!confirmId && asking[0]) setConfirmId(asking[0].id);
  }, [asking, confirmId]);
  const confirmFound = (snap?.items ?? []).find((i) => i.id === confirmId) ?? null;
  const lastConfirm = useRef<Item | null>(null);
  if (confirmFound) lastConfirm.current = confirmFound;
  const confirming = confirmId ? (confirmFound ?? lastConfirm.current) : null;

  // Someone sending here for the first time compares codes: show ours.
  const pairKey = (p: Pairing) => `${p.peerId}:${p.code}`;
  const [pairingKey, setPairingKey] = useState<string | null>(null);
  const seenPairing = useRef(new Set<string>());
  const pairings = useMemo(() => snap?.pairing ?? [], [snap]);
  useEffect(() => {
    if (pairingKey) return;
    const next = pairings.find((p) => !seenPairing.current.has(pairKey(p)));
    if (next) setPairingKey(pairKey(next));
  }, [pairings, pairingKey]);
  const pairingFound = pairings.find((p) => pairKey(p) === pairingKey) ?? null;
  const lastPairing = useRef<Pairing | null>(null);
  if (pairingFound) lastPairing.current = pairingFound;
  const pairingShown = pairingKey ? (pairingFound ?? lastPairing.current) : null;

  const updates = useUpdates(snap, run);
  const updateBanner = usePresence(
    useMemo(() => (updates.bannerShown ? ['update'] : []), [updates.bannerShown]),
    (k) => k,
    320,
  );

  // The local network warning folds away once access is allowed.
  const blockedNow = snap?.network.localNetworkBlocked ?? false;
  const netBanner = usePresence(useMemo(() => (blockedNow ? ['net'] : []), [blockedNow]), (k) => k, 320);

  // Files dragged onto the window go to the picked devices.
  const selRef = useRef(sels);
  selRef.current = sels;
  const peersRef = useRef(peers);
  peersRef.current = peers;
  useEffect(
    () =>
      onFileDrag((d) => {
        if ('over' in d) return setDragging(d.over);
        setDragging(false);
        const targets = selRef.current;
        if (!targets.length) return flash('Pick a device first, then drop the files.');
        const ids = targets.map((p) => p.id);
        const batch = 'files' in d ? { files: d.files } : { paths: d.dropped };
        void run(api.send(ids, batch)).then((r) => r && flash(sentLine(r, peersRef.current)));
      }),
    [flash, run],
  );

  if (!snap) {
    return (
      <div className="app loading">
        <div className="top" data-tauri-drag-region>
          <span className="brand">
            <Logo />
            One Drop
          </span>
        </div>
      </div>
    );
  }

  const ctx: Ctx = {
    snap,
    sel,
    sels,
    pick: pickOne,
    toggle,
    go: (t) => {
      setTab(t);
      setSheet(null);
    },
    open: setSheet,
    review: (item) => setReviewId(item.id),
    run,
    flash,
    updates,
  };

  const liveCount = snap.items.filter(isLive).length;
  const vis = snap.settings.visibility;
  const visLong = { everyone: 'Visible on this network', trusted: 'Visible to trusted only', hidden: 'Hidden' }[vis];
  const visShort = { everyone: 'Visible', trusted: 'Trusted only', hidden: 'Hidden' }[vis];
  const isMac = snap.me.os === 'macos';
  // Only the Mac app draws its window buttons over the header.
  const lights = inTauri && isMac;
  const toggleTheme = () => run(api.setAppearance(dark ? 'light' : 'dark'));
  const themeLabel = dark ? 'Switch to light theme' : 'Switch to dark theme';

  return (
    <div className={'app' + (isMac ? ' mac' : '') + (lights ? ' lights' : '')}>
      <header className="top" data-tauri-drag-region>
        <span className="brand" data-tauri-drag-region>
          <Logo />
          <span className="brand-name" data-tauri-drag-region>
            One Drop
          </span>
        </span>
        <NavPills tab={tab} go={ctx.go} liveCount={liveCount} />
        <span className="grow" data-tauri-drag-region />
        <button
          className={'vis' + (vis === 'hidden' ? ' off' : '')}
          onClick={() => ctx.go('settings')}
          aria-label={visLong}
          title={visLong}
        >
          <i />
          <span className="long">{visLong}</span>
          <span className="short">{visShort}</span>
        </button>
        <button className="icon-btn" onClick={toggleTheme} aria-label={themeLabel} title={themeLabel}>
          <span className="spin-in" key={dark ? 'sun' : 'moon'}>
            {dark ? <Sun /> : <Moon />}
          </span>
        </button>
      </header>

      <div className="scroll" ref={scrollRef}>
        <main className={'main page' + (tab !== shown ? ' leaving' : '')} key={shown}>
          {updateBanner.map(({ key, leaving }) => (
            <div key={key} className={'collapse' + (leaving ? ' leaving' : '')}>
              <div>
                <UpdateBanner u={updates} />
              </div>
            </div>
          ))}
          {netBanner.map(({ key, leaving }) => (
            <div key={key} className={'collapse' + (leaving ? ' leaving' : '')}>
              <div>
                <NetworkBlocked ctx={ctx} />
              </div>
            </div>
          ))}
          {snap.network.problem && (
            <div className="banner" style={{ marginBottom: 20 }}>
              {snap.network.problem}
            </div>
          )}
          {shown === 'nearby' && <Nearby ctx={ctx} />}
          {shown === 'transfers' && <Transfers ctx={ctx} />}
          {shown === 'history' && <History ctx={ctx} />}
          {shown === 'settings' && <Settings ctx={ctx} />}
        </main>
      </div>

      <nav className="tabbar" aria-label="Sections">
        <span
          className="tab-pill"
          style={{ '--tab': TABS.findIndex((t) => t.id === tab) } as CSSProperties}
          aria-hidden="true"
        />
        {TABS.map((t) => (
          <button key={t.id} onClick={() => ctx.go(t.id)} aria-current={tab === t.id ? 'page' : undefined}>
            {TabIcons[t.id]}
            {t.label}
            {t.id === 'transfers' && liveCount > 0 && (
              <span className="count pop" key={liveCount}>
                {liveCount}
              </span>
            )}
          </button>
        ))}
      </nav>

      {/* One dialog at a time: the code check the user just started, then
          an offer, then a device comparing codes, then something shared
          from another app. The others wait. */}
      {reviewing && !confirming && <OfferDialog ctx={ctx} item={reviewing} close={() => setReviewId(null)} />}
      {confirming && (
        <ConfirmDialog key={confirming.id} ctx={ctx} item={confirming} close={() => setConfirmId(null)} />
      )}
      {pairingShown && !confirming && !reviewing && !sheet && (
        <PairingDialog
          key={pairingKey}
          pairing={pairingShown}
          gone={!pairingFound}
          close={() => {
            if (pairingKey) seenPairing.current.add(pairingKey);
            setPairingKey(null);
          }}
        />
      )}
      {snap.shared && !confirming && !reviewing && !sheet && !pairingShown && (
        <ShareDialog ctx={ctx} shared={snap.shared} close={() => void ctx.run(api.dropShared())} />
      )}
      {sheet === 'text' && sels.length > 0 && <TextDialog ctx={ctx} peers={sels} close={() => setSheet(null)} />}
      {sheet === 'pair' && <PairDialog ctx={ctx} close={() => setSheet(null)} />}
      {toast && (
        <div className={'toast' + (toast.out ? ' out' : '')} role="status" key={toast.id}>
          {toast.msg}
        </div>
      )}
      {dragging && (
        <div className="drop-overlay">{sels.length ? `Drop to send to ${names(sels)}` : 'Pick a device first'}</div>
      )}
    </div>
  );
}
