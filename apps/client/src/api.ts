// The bridge to the engines.
//  - In the One Drop app, the Rust engine does the work: every call goes
//    through `invoke` and state arrives as the `state` event. The browser
//    engine (web/engine.ts) runs next to it, so browsers on the One Drop
//    website show up on the radar too. Their ids start with "web:" (devices)
//    and "w-" (transfers); calls about them go to the browser engine.
//  - On the website, the browser engine does everything.
//  - With ?mock in the address, a pretend engine stands in, so the UI can be
//    designed without devices.

import type { Appearance, PairInfo, Snapshot, UpdateInfo, UpdateProgress, Visibility } from './types';
import { createMock } from './mock';
import { cleanCode } from './web/lobby';
import { filesFromDrop, isWebId, pickFiles, SITE, WebEngine, type FileSource, type PickedFile } from './web/engine';

export const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

const mock = !inTauri && new URLSearchParams(location.search).has('mock') ? createMock() : null;

/** True when this runs as the website. */
export const onWebsite = !inTauri && !mock;

/** The browser engine: always on the website; in the app once the Rust
 *  engine has said who this device is. */
let web: WebEngine | null = onWebsite ? new WebEngine() : null;
let lastRust: Snapshot | null = null;

/** In the app, browsers may find it unless the user turned that off. */
const BROWSERS_KEY = 'onedrop.browsers';
export const browsersAllowed = () => localStorage.getItem(BROWSERS_KEY) !== 'off';

function attachWeb(rust: Snapshot) {
  if (!inTauri || !browsersAllowed()) return;
  const me = rust.me;
  const side = { id: me.id, name: rust.settings.name, os: me.os, kind: me.kind };
  const renamed = web?.app?.name !== side.name;
  if (!web) web = new WebEngine(side);
  else web.app = side;
  // The app's settings rule browsers too.
  if (web.settings.autoAccept !== rust.settings.autoAccept) web.setSetting('autoAccept', rust.settings.autoAccept);
  if (web.settings.visibility !== rust.settings.visibility) web.setSetting('visibility', rust.settings.visibility);
  if (renamed) web.setSetting('name', side.name);
  web.hideApps = new Set(rust.peers.map((p) => p.id));
}

function merge(rust: Snapshot): Snapshot {
  if (!web) return rust;
  const items = [...web.items, ...rust.items].sort((a, b) => b.at - a.at);
  return {
    ...rust,
    peers: [...rust.peers, ...web.peerList()],
    items,
    pairing: [...rust.pairing, ...web.pairing],
    settings: { ...rust.settings, trusted: [...rust.settings.trusted, ...web.trustedList()] },
  };
}

function current(): Snapshot | null {
  if (inTauri) return lastRust ? merge(lastRust) : null;
  return web ? web.snapshot() : null;
}

/** Calls the browser engine. Runs at once (not after an await), so a file
 *  picker it opens still counts as part of the user's click. */
function webCall(cmd: string, a: Record<string, any>): unknown {
  const w = web!;
  switch (cmd) {
    case 'get_state':
      return current();
    case 'respond_offer':
      return w.respond(a.id, a.accept, a.trust);
    case 'confirm_code':
      return w.confirm(a.id, a.ok);
    case 'pause_transfer':
      return w.pause(a.id);
    case 'resume_transfer':
      return w.resume(a.id);
    case 'cancel_transfer':
      return w.cancel(a.id);
    case 'remove_item':
      return w.remove(a.id);
    case 'clear_history':
      return w.clearHistory();
    case 'open_item':
    case 'reveal_item': {
      if (inTauri) {
        const path = w.whereSaved(a.id);
        if (!path) throw 'That file is no longer here';
        return tauriInvoke(cmd === 'open_item' ? 'web_open' : 'web_reveal', { path });
      }
      if (!w.saveToDownloads(a.id)) throw 'Files received before this page was opened are in your downloads.';
      return true;
    }
    case 'copy_text':
      return copy(w.items.find((i) => i.id === a.id)?.text ?? '');
    case 'untrust':
      return w.untrust(a.id);
    case 'set_name':
      return w.setSetting('name', String(a.name).trim().slice(0, 40) || w.settings.name);
    case 'set_appearance':
      return w.setSetting('appearance', a.appearance as Appearance);
    case 'set_visibility':
      return w.setSetting('visibility', a.visibility as Visibility);
    case 'set_auto_accept':
      return w.setSetting('autoAccept', !!a.on);
    case 'set_check_updates':
    case 'choose_save_dir':
    case 'open_network_settings':
      return false;
    case 'check_update':
      return null;
    case 'install_update':
      throw 'The website is always the newest version.';
    case 'open_release_notes':
      return void window.open('https://github.com/huraira-younas/one_drop/releases/latest', '_blank', 'noopener');
    case 'pair_info':
      return w.pairInfo();
    case 'add_address':
      return w.join(String(a.address));
    default:
      throw `Unknown command ${cmd}`;
  }
}

async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    const t = document.createElement('textarea');
    t.value = text;
    document.body.appendChild(t);
    t.select();
    document.execCommand('copy');
    t.remove();
  }
}

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>(cmd, args);
}

/** Calls about browser devices go to the browser engine. */
function forWeb(cmd: string, a: Record<string, unknown>): boolean {
  if (!web) return false;
  if (!inTauri) return true;
  const id = (a.peerId ?? a.id) as string | undefined;
  if (typeof id === 'string' && isWebId(id)) return true;
  // A code or website link typed or scanned in the app: a browser's room.
  if (cmd === 'add_address') {
    const text = String(a.address ?? '');
    return text.startsWith(SITE) || text.includes('#join=') || cleanCode(text) !== null;
  }
  return false;
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const a = args ?? {};
  if (mock) return mock.call(cmd, a) as Promise<T>;
  if (forWeb(cmd, a)) {
    const out = webCall(cmd, a);
    web?.emit();
    return (await out) as T;
  }
  const out = await tauriInvoke<T>(cmd, a);
  if (cmd === 'clear_history') web?.clearHistory();
  return out;
}

const listeners = new Set<(s: Snapshot) => void>();
const push = () => {
  const s = current();
  if (!s) return;
  listeners.forEach((cb) => cb(s));
  toPanel(s);
};

// ---- Quick Drop ------------------------------------------------------------
// The menu bar panel (panel.html) runs no engine of its own: this window
// sends it every snapshot, browsers included, and sends what it asks for.

let panelSeen = false;
function toPanel(s: Snapshot) {
  if (!panelSeen) return;
  void import('@tauri-apps/api/event').then(({ emitTo }) => emitTo('panel', 'panel-state', s)).catch(() => {});
}

/** What Quick Drop may ask this window to do. */
export type PanelAsk =
  | { id: number; op: 'send'; ids: string[]; batch: Batch }
  | { id: number; op: 'call'; cmd: string; args: Record<string, unknown> };

/** Quick Drop asks only for these. */
const PANEL_CALLS = new Set(['respond_offer', 'set_visibility', 'cancel_transfer', 'open_item', 'reveal_item', 'copy_text']);

if (inTauri && !location.pathname.endsWith('panel.html')) {
  void import('@tauri-apps/api/event').then(({ listen, emitTo }) => {
    void listen('panel-hello', () => {
      panelSeen = true;
      const s = current();
      if (s) void emitTo('panel', 'panel-state', s);
    });
    // The app says when the panel opens and closes; nothing is sent while
    // it is closed.
    void listen('panel-open', () => {
      panelSeen = true;
      const s = current();
      if (s) void emitTo('panel', 'panel-state', s);
    });
    void listen('panel-hidden', () => {
      panelSeen = false;
    });
    // An open panel says hello again when this page (re)loads.
    void emitTo('panel', 'panel-main-ready').catch(() => {});
    void listen<PanelAsk>('panel-ask', async (e) => {
      const ask = e.payload;
      let reply: { id: number; value?: unknown; error?: string };
      try {
        if (ask.op === 'send') reply = { id: ask.id, value: await send(ask.ids, ask.batch) };
        else if (PANEL_CALLS.has(ask.cmd)) reply = { id: ask.id, value: await call(ask.cmd, ask.args) };
        else throw `Quick Drop cannot ${ask.cmd}`;
      } catch (err) {
        reply = { id: ask.id, error: errText(err) };
      }
      void emitTo('panel', 'panel-answer', reply);
    });
  });
}

let webSubscribed = false;
function watchWeb() {
  if (web && !webSubscribed) {
    webSubscribed = true;
    web.subscribe(push);
  }
}

/** Calls `cb` with every new snapshot; returns an unsubscribe function. */
export function onState(cb: (s: Snapshot) => void): () => void {
  if (mock) return mock.subscribe(cb);
  listeners.add(cb);
  watchWeb();
  let stop: (() => void) | null = null;
  let cancelled = false;
  if (inTauri) {
    import('@tauri-apps/api/event').then(({ listen }) =>
      listen<Snapshot>('state', (e) => {
        lastRust = e.payload;
        attachWeb(e.payload);
        watchWeb();
        push();
      }).then((un) => {
        if (cancelled) un();
        else stop = un;
      }),
    );
  }
  return () => {
    cancelled = true;
    listeners.delete(cb);
    stop?.();
  };
}

async function getState(): Promise<Snapshot> {
  if (mock) return mock.call('get_state', {}) as Promise<Snapshot>;
  if (!inTauri) {
    await web!.ready;
    return web!.snapshot();
  }
  lastRust = await tauriInvoke<Snapshot>('get_state');
  attachWeb(lastRust);
  watchWeb();
  return merge(lastRust);
}

/** Download progress while an update installs. */
export function onUpdateProgress(cb: (p: UpdateProgress) => void): () => void {
  if (mock) return mock.onProgress(cb);
  if (!inTauri) return () => {};
  let stop: (() => void) | null = null;
  let cancelled = false;
  import('@tauri-apps/api/event').then(({ listen }) =>
    listen<UpdateProgress>('update-progress', (e) => cb(e.payload)).then((un) => {
      if (cancelled) un();
      else stop = un;
    }),
  );
  return () => {
    cancelled = true;
    stop?.();
  };
}

export type DragState = { over: boolean } | { dropped: string[] } | { files: PickedFile[] };

/** Files dragged onto the window. The app gets real paths; a browser gets
 *  the files themselves. */
export function onFileDrag(cb: (d: DragState) => void): () => void {
  if (!inTauri) {
    if (mock) return () => {};
    let depth = 0;
    const has = (e: DragEvent) => !!e.dataTransfer && [...e.dataTransfer.types].includes('Files');
    const enter = (e: DragEvent) => {
      if (!has(e)) return;
      e.preventDefault();
      if (depth++ === 0) cb({ over: true });
    };
    const over = (e: DragEvent) => {
      if (has(e)) e.preventDefault();
    };
    const leave = (e: DragEvent) => {
      if (!has(e)) return;
      if (--depth <= 0) {
        depth = 0;
        cb({ over: false });
      }
    };
    const drop = (e: DragEvent) => {
      if (!has(e)) return;
      e.preventDefault();
      depth = 0;
      cb({ over: false });
      filesFromDrop(e.dataTransfer!).then((files) => files.length && cb({ files }));
    };
    window.addEventListener('dragenter', enter);
    window.addEventListener('dragover', over);
    window.addEventListener('dragleave', leave);
    window.addEventListener('drop', drop);
    return () => {
      window.removeEventListener('dragenter', enter);
      window.removeEventListener('dragover', over);
      window.removeEventListener('dragleave', leave);
      window.removeEventListener('drop', drop);
    };
  }
  let stop: (() => void) | null = null;
  let cancelled = false;
  import('@tauri-apps/api/webview').then(({ getCurrentWebview }) =>
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const p = e.payload;
        if (p.type === 'enter' || p.type === 'over') cb({ over: true });
        else if (p.type === 'leave') cb({ over: false });
        else if (p.type === 'drop') cb({ dropped: p.paths });
      })
      .then((un) => {
        if (cancelled) un();
        else stop = un;
      }),
  );
  return () => {
    cancelled = true;
    stop?.();
  };
}

/** The app's code for browsers, or null when browsers cannot find it. */
export function webPairInfo(): (PairInfo & { code: string }) | null {
  if (!inTauri || !web || !web.supported) return null;
  return { ...web.pairInfo(), code: web.myCode };
}

/** Turns browser discovery in the app on or off (reloads the page). */
export function setBrowsersAllowed(on: boolean) {
  localStorage.setItem(BROWSERS_KEY, on ? 'on' : 'off');
  location.reload();
}

// ---- sending to one or more devices ----------------------------------------------

/** What to send. `pick` opens the file picker (call it straight from a click). */
export type Batch =
  | { text: string }
  | { paths: string[] }
  | { files: PickedFile[] }
  /** `native`: always the system picker (Quick Drop asks from another window). */
  | { pick: { folder: boolean; native?: boolean } }
  | { shared: number };

/** How a send went for one device. */
export interface SendResult {
  peerId: string;
  error?: string;
}

/** What the Rust engine reports after sending to several devices. */
interface Sent {
  results: { peerId: string; id: string | null; error: string | null }[];
  paths: string[];
  text: string | null;
}

const errText = (e: unknown) => (typeof e === 'string' ? e : e instanceof Error ? e.message : 'Could not send');

/** A file the app picked or was given, read through Rust for a browser. */
class RustFile implements FileSource {
  constructor(
    private handle: number,
    readonly name: string,
    readonly size: number,
  ) {}
  slice(start: number, end: number) {
    return { arrayBuffer: () => tauriInvoke<ArrayBuffer>('web_read', { handle: this.handle, offset: start, len: end - start }) };
  }
}

/** Sends files on disk to browsers, through the browser engine. */
async function pathsToBrowsers(ids: string[], paths: string[]): Promise<SendResult[]> {
  if (!ids.length) return [];
  if (!paths.length) return ids.map((peerId) => ({ peerId, error: 'Send to browsers on their own: pick the files again for them.' }));
  let list: { handle: number; relPath: string; size: number }[];
  try {
    list = await tauriInvoke('web_sources', { paths });
  } catch (e) {
    // The apps may have started already: report this for browsers only.
    return ids.map((peerId) => ({ peerId, error: errText(e) }));
  }
  if (!list.length) return ids.map((peerId) => ({ peerId, error: 'There are no files in that folder.' }));
  const files = list.map((f) => ({ file: new RustFile(f.handle, f.relPath.split('/').pop()!, f.size), path: f.relPath }));
  // The files are forgotten once every send of them is over.
  let left = ids.length;
  const ended = () => {
    if (--left === 0) void tauriInvoke('web_sources_done', { handles: list.map((f) => f.handle) }).catch(() => {});
  };
  return ids.map((peerId) => {
    try {
      web!.sendFiles(peerId, files, false, ended);
      return { peerId };
    } catch (e) {
      ended();
      return { peerId, error: errText(e) };
    }
  });
}

function toBrowsers(ids: string[], send: (id: string) => unknown): SendResult[] {
  return ids.map((peerId) => {
    try {
      send(peerId);
      return { peerId };
    } catch (e) {
      return { peerId, error: errText(e) };
    }
  });
}

const fromRust = (sent: Sent): SendResult[] =>
  sent.results.map((r) => (r.error ? { peerId: r.peerId, error: r.error } : { peerId: r.peerId }));

/** Sends the same thing to each device: apps through Rust, browsers through
 *  the browser engine. Null when the picker was closed. Throws only when it
 *  started nowhere. */
async function send(peerIds: string[], b: Batch): Promise<SendResult[] | null> {
  if (!peerIds.length) throw 'Pick a device first';
  const out = await sendAll(peerIds, b);
  if (out && out.every((r) => r.error)) throw out[0].error;
  return out;
}

function sendAll(peerIds: string[], b: Batch): Promise<SendResult[] | null> {
  const w = web;
  const browsers = inTauri ? peerIds.filter(isWebId) : w ? peerIds : [];
  const apps = peerIds.filter((id) => !browsers.includes(id));
  // The file picker must open in the same turn as the click (no await before it).
  if ('pick' in b && !apps.length && w && !b.pick.native) {
    return pickFiles(b.pick.folder).then((files) =>
      files ? toBrowsers(browsers, (id) => w.sendFiles(id, files, b.pick.folder)) : null,
    );
  }
  return (async () => {
    if (mock) {
      if ('pick' in b) {
        const sent = (await mock.call('pick_and_send', { peerIds, folder: b.pick.folder })) as Sent | null;
        return sent && fromRust(sent);
      }
      if ('shared' in b) return fromRust((await mock.call('send_shared', { peerIds, id: b.shared })) as Sent);
      const cmd = 'text' in b ? 'send_text' : 'send_paths';
      return Promise.all(
        peerIds.map((peerId) =>
          mock.call(cmd, { peerId, ...b }).then(
            () => ({ peerId }),
            (e) => ({ peerId, error: errText(e) }),
          ),
        ),
      );
    }
    const results: SendResult[] = [];
    if ('text' in b) {
      if (w) results.push(...toBrowsers(browsers, (id) => w.sendText(id, b.text)));
      for (const peerId of apps) {
        await tauriInvoke('send_text', { peerId, text: b.text }).then(
          () => results.push({ peerId }),
          (e) => results.push({ peerId, error: errText(e) }),
        );
      }
    } else if ('files' in b) {
      if (w) results.push(...toBrowsers(browsers, (id) => w.sendFiles(id, b.files)));
      results.push(...apps.map((peerId) => ({ peerId, error: 'Drop the files on the window to send them to an app.' })));
    } else if ('paths' in b) {
      for (const peerId of apps) {
        await tauriInvoke('send_paths', { peerId, paths: b.paths }).then(
          () => results.push({ peerId }),
          (e) => results.push({ peerId, error: errText(e) }),
        );
      }
      results.push(...(await pathsToBrowsers(browsers, b.paths)));
    } else if ('pick' in b) {
      const sent = await tauriInvoke<Sent | null>('pick_and_send', { peerIds: apps, folder: b.pick.folder });
      if (!sent) return null;
      results.push(...fromRust(sent), ...(await pathsToBrowsers(browsers, sent.paths)));
    } else {
      const sent = await tauriInvoke<Sent>('send_shared', { peerIds: apps, id: b.shared });
      results.push(...fromRust(sent));
      const text = sent.text;
      if (text !== null && w) results.push(...toBrowsers(browsers, (id) => w.sendText(id, text)));
      else results.push(...(await pathsToBrowsers(browsers, sent.paths)));
    }
    // In the order the devices were picked.
    return peerIds.map((id) => results.find((r) => r.peerId === id) ?? { peerId: id, error: 'Could not send' });
  })();
}

export const api = {
  getState,
  /** Sends the same thing to one or more devices. */
  send,
  dropShared: () => call<void>('drop_shared'),
  respond: (id: string, accept: boolean, trust: boolean) =>
    call<void>('respond_offer', { id, accept, trust }),
  /** Before sending: `ok` when the other screen shows the same code. */
  confirmCode: (id: string, ok: boolean) => call<void>('confirm_code', { id, ok }),
  pause: (id: string) => call<void>('pause_transfer', { id }),
  resume: (id: string) => call<void>('resume_transfer', { id }),
  cancel: (id: string) => call<void>('cancel_transfer', { id }),
  remove: (id: string) => call<void>('remove_item', { id }),
  clearHistory: () => call<void>('clear_history'),
  /** False when the file could run code and was shown in its folder instead. */
  open: (id: string) => call<boolean>('open_item', { id }),
  reveal: (id: string) => call<void>('reveal_item', { id }),
  copyText: (id: string) => call<void>('copy_text', { id }),
  setName: (name: string) => call<void>('set_name', { name }),
  setAppearance: (appearance: Appearance) => call<void>('set_appearance', { appearance }),
  setVisibility: (visibility: Visibility) => call<void>('set_visibility', { visibility }),
  /** Android back on the first page: leaves the app, and other devices stop
   *  seeing this one until it is opened again (unless files are moving). */
  leaveApp: async () => {
    if (!inTauri) return;
    const away = await tauriInvoke<boolean>('set_away', { away: true });
    web?.setAway(away);
    await tauriInvoke<void>('leave_app');
  },
  /** On screen again after `leaveApp`: visible to others as before. */
  backOnScreen: async () => {
    if (!inTauri) return;
    web?.setAway(false);
    await tauriInvoke<boolean>('set_away', { away: false });
  },
  setAutoAccept: (on: boolean) => call<void>('set_auto_accept', { on }),
  setCheckUpdates: (on: boolean) => call<void>('set_check_updates', { on }),
  /** Null when this is the newest version. Desktop only. */
  checkUpdate: () => call<UpdateInfo | null>('check_update'),
  /** Downloads and installs the update found by the last check, then restarts. */
  installUpdate: () => call<void>('install_update'),
  /** Opens the newest release on GitHub in the browser. */
  openReleaseNotes: () => call<void>('open_release_notes'),
  chooseSaveDir: () => call<boolean>('choose_save_dir'),
  untrust: (id: string) => call<void>('untrust', { id }),
  pairInfo: () => call<PairInfo>('pair_info'),
  openNetworkSettings: () => call<void>('open_network_settings'),
  addAddress: (address: string) => call<string>('add_address', { address }),
};