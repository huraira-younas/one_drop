// The bridge to the Rust engine. Inside Tauri every call goes through
// `invoke` and state arrives as the `state` event. In a plain browser
// (`npm run web`) a small simulated engine stands in, so the UI can be
// designed and checked without the app.

import type { Appearance, PairInfo, Snapshot, UpdateInfo, UpdateProgress, Visibility } from './types';
import { createMock } from './mock';

export const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

const mock = inTauri ? null : createMock();

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (mock) return mock.call(cmd, args ?? {}) as Promise<T>;
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>(cmd, args);
}

/** Calls `cb` with every new snapshot; returns an unsubscribe function. */
export function onState(cb: (s: Snapshot) => void): () => void {
  if (mock) return mock.subscribe(cb);
  let stop: (() => void) | null = null;
  let cancelled = false;
  import('@tauri-apps/api/event').then(({ listen }) =>
    listen<Snapshot>('state', (e) => cb(e.payload)).then((un) => {
      if (cancelled) un();
      else stop = un;
    }),
  );
  return () => {
    cancelled = true;
    stop?.();
  };
}

/** Download progress while an update installs. */
export function onUpdateProgress(cb: (p: UpdateProgress) => void): () => void {
  if (mock) return mock.onProgress(cb);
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

export type DragState = { over: boolean } | { dropped: string[] };

/** Files dragged onto the window. Only Tauri gives real paths. */
export function onFileDrag(cb: (d: DragState) => void): () => void {
  if (!inTauri) return () => {};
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

export const api = {
  getState: () => call<Snapshot>('get_state'),
  sendPaths: (peerId: string, paths: string[]) => call<string>('send_paths', { peerId, paths }),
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
