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
import { filesFromDrop, isWebId, pickFiles, SITE, WebEngine, type PickedFile } from './web/engine';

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
    case 'pick_and_send':
      return pickFiles(!!a.folder).then((files) => (files ? w.sendFiles(a.peerId, files, !!a.folder) : null));
    case 'send_files':
      return w.sendFiles(a.peerId, a.files as PickedFile[]);
    case 'send_paths':
    case 'send_shared':
      throw 'A browser can only get files you pick here. Use Files to choose them.';
    case 'send_text':
      return w.sendText(a.peerId, a.text);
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
  if (s) listeners.forEach((cb) => cb(s));
};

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

export const api = {
  getState,
  sendPaths: (peerId: string, paths: string[]) => call<string>('send_paths', { peerId, paths }),
  /** Website: files dropped on the page. */
  sendFiles: (peerId: string, files: PickedFile[]) => call<string>('send_files', { peerId, files }),
  pickAndSend: (peerId: string, folder: boolean) =>
    call<string | null>('pick_and_send', { peerId, folder }),
  sendText: (peerId: string, text: string) => call<string>('send_text', { peerId, text }),
  sendShared: (peerId: string, id: number) => call<string>('send_shared', { peerId, id }),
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