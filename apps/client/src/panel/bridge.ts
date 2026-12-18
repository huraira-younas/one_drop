// How Quick Drop reaches the engines. In the app it runs no engine of its
// own: the main window's page sends it every snapshot (browsers included)
// and sends what it asks for (see "Quick Drop" in ../api.ts). With ?mock in
// the address it uses the pretend engine, for designing in a browser.

import { api, inTauri, onState, type Batch, type PanelAsk, type SendResult } from '../api';
import type { Snapshot, Visibility } from '../types';

/** Where files were dragged: a point in the page, and the paths or names. */
export type Drag =
  | { type: 'over'; x: number; y: number }
  | { type: 'leave' }
  | { type: 'drop'; x: number; y: number; paths: string[] };

export interface Bridge {
  subscribe(cb: (s: Snapshot) => void): () => void;
  send(ids: string[], batch: Batch): Promise<SendResult[] | null>;
  respond(id: string, accept: boolean): Promise<unknown>;
  setVisibility(v: Visibility): Promise<unknown>;
  cancel(id: string): Promise<unknown>;
  onDrag(cb: (d: Drag) => void): () => void;
  /** Called each time the panel is shown. */
  onShown(cb: () => void): () => void;
  hide(): void;
  openMain(): void;
}

type Ask = PanelAsk extends infer A ? (A extends PanelAsk ? Omit<A, 'id'> : never) : never;

function tauriBridge(): Bridge {
  const events = import('@tauri-apps/api/event');
  const invoke = (cmd: string) => import('@tauri-apps/api/core').then(({ invoke }) => invoke(cmd));
  let seq = 0;
  const waiting = new Map<number, { ok: (v: any) => void; fail: (e: string) => void }>();
  void events.then(({ listen }) =>
    listen<{ id: number; value?: unknown; error?: string }>('panel-answer', (e) => {
      const w = waiting.get(e.payload.id);
      if (!w) return;
      waiting.delete(e.payload.id);
      if (e.payload.error !== undefined) w.fail(e.payload.error);
      else w.ok(e.payload.value);
    }),
  );
  const ask = (a: Ask) =>
    new Promise<any>((ok, fail) => {
      const id = ++seq;
      waiting.set(id, { ok, fail });
      void events.then(({ emitTo }) => emitTo('main', 'panel-ask', { ...a, id }));
      // A file picker waits for the user; anything else answers quickly,
      // unless the main window's page is not there to answer.
      if (a.op === 'send' && 'pick' in a.batch) return;
      window.setTimeout(() => {
        if (waiting.delete(id)) fail('One Drop did not answer. Try again, or open One Drop.');
      }, 15_000);
    });
  const listenTo = <T>(name: string, cb: (payload: T) => void) => {
    let stop: (() => void) | null = null;
    let cancelled = false;
    void events.then(({ listen }) =>
      listen<T>(name, (e) => cb(e.payload)).then((un) => {
        if (cancelled) un();
        else stop = un;
      }),
    );
    return () => {
      cancelled = true;
      stop?.();
    };
  };
  const hello = () => void events.then(({ emitTo }) => emitTo('main', 'panel-hello'));
  return {
    subscribe(cb) {
      // The main window's page sends every snapshot, browsers included. If
      // it has not been heard from lately, the app's own state is used.
      let heard = 0;
      const quiet = () => Date.now() - heard > 3000;
      const stopPanel = listenTo<Snapshot>('panel-state', (s) => {
        heard = Date.now();
        cb(s);
      });
      // The main page answers each of the app's snapshots at once; only if
      // it stays silent is the app's own used.
      const stopRust = listenTo<Snapshot>('state', (s) => {
        if (document.visibilityState === 'hidden') return;
        const at = Date.now();
        window.setTimeout(() => heard < at && cb(s), 500);
      });
      // The app makes the panel hidden, ahead of time: it draws the app's
      // own state at once, so it is ready before it is first shown.
      void import('@tauri-apps/api/core').then(({ invoke }) =>
        invoke<Snapshot>('get_state').then((s) => quiet() && cb(s)),
      );
      if (document.visibilityState !== 'hidden') hello();
      return () => {
        stopPanel();
        stopRust();
      };
    },
    send: (ids, batch) => ask({ op: 'send', ids, batch }),
    respond: (id, accept) => ask({ op: 'call', cmd: 'respond_offer', args: { id, accept, trust: false } }),
    setVisibility: (visibility) => ask({ op: 'call', cmd: 'set_visibility', args: { visibility } }),
    cancel: (id) => ask({ op: 'call', cmd: 'cancel_transfer', args: { id } }),
    onDrag(cb) {
      let stop: (() => void) | null = null;
      let cancelled = false;
      void import('@tauri-apps/api/webview').then(({ getCurrentWebview }) =>
        getCurrentWebview()
          .onDragDropEvent((e) => {
            const p = e.payload;
            // Windows gives the place in physical pixels; macOS and Linux
            // already give it in the page's own units.
            const r = document.documentElement.dataset.os === 'win' ? window.devicePixelRatio || 1 : 1;
            if (p.type === 'leave') cb({ type: 'leave' });
            else if (p.type === 'drop') cb({ type: 'drop', x: p.position.x / r, y: p.position.y / r, paths: p.paths });
            else cb({ type: 'over', x: p.position.x / r, y: p.position.y / r });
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
    },
    onShown(cb) {
      // Also when the main window's page (re)loads, so it starts sending.
      const stopReady = listenTo('panel-main-ready', () => document.visibilityState !== 'hidden' && hello());
      // The app also tells the main window's page, which sends the latest.
      const stopShown = listenTo('panel-shown', cb);
      return () => {
        stopReady();
        stopShown();
      };
    },
    hide: () => void invoke('panel_hide'),
    openMain: () => void invoke('panel_open_main'),
  };
}

/** In a browser with ?mock: the pretend engine, and ordinary drag events. */
function mockBridge(): Bridge {
  return {
    subscribe(cb) {
      const stop = onState(cb);
      void api.getState().then(cb);
      return stop;
    },
    send: (ids, batch) => api.send(ids, batch),
    respond: (id, accept) => api.respond(id, accept, false),
    setVisibility: (v) => api.setVisibility(v),
    cancel: (id) => api.cancel(id),
    onDrag(cb) {
      const has = (e: DragEvent) => !!e.dataTransfer && [...e.dataTransfer.types].includes('Files');
      const over = (e: DragEvent) => {
        if (!has(e)) return;
        e.preventDefault();
        cb({ type: 'over', x: e.clientX, y: e.clientY });
      };
      const leave = (e: DragEvent) => {
        if (has(e) && !e.relatedTarget) cb({ type: 'leave' });
      };
      const drop = (e: DragEvent) => {
        if (!has(e)) return;
        e.preventDefault();
        const names = [...(e.dataTransfer?.files ?? [])].map((f) => f.name);
        cb({ type: 'drop', x: e.clientX, y: e.clientY, paths: names });
      };
      window.addEventListener('dragover', over);
      window.addEventListener('dragleave', leave);
      window.addEventListener('drop', drop);
      return () => {
        window.removeEventListener('dragover', over);
        window.removeEventListener('dragleave', leave);
        window.removeEventListener('drop', drop);
      };
    },
    onShown: () => () => {},
    hide: () => console.info('Quick Drop: hide'),
    openMain: () => console.info('Quick Drop: open the main window'),
  };
}

export const bridge: Bridge = inTauri ? tauriBridge() : mockBridge();
