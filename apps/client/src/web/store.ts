// Where received files go.
//  - In a browser: the origin's private file system (OPFS) when there is
//    one, so a large file sits on disk and not in memory; otherwise memory.
//    The user saves them to Downloads: one file as itself, several as a .zip
//    that is put together from the stored files without copying them.
//  - In the One Drop app: straight into its save folder, written by Rust.

import { b64 } from './util';

const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export interface Saved {
  path: string;
  size: number;
  crc: number;
  blob?: Blob;
}

export interface FileSink {
  write(chunk: Uint8Array): Promise<void>;
  close(): Promise<Saved>;
}

export interface Inbox {
  file(path: string, size: number): Promise<FileSink>;
  /** Everything arrived. Returns where the app saved it, if it did. */
  finish(): Promise<string | null>;
  abort(): Promise<void>;
}

// --- CRC-32, for the .zip ----------------------------------------------------

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(crc: number, data: Uint8Array): number {
  let c = ~crc >>> 0;
  for (let i = 0; i < data.length; i++) c = CRC_TABLE[(c ^ data[i]) & 0xff] ^ (c >>> 8);
  return ~c >>> 0;
}

// --- Browser ----------------------------------------------------------------

let opfsRoot: Promise<FileSystemDirectoryHandle | null> | null = null;

/** The inbox folder in the origin's private storage, emptied once per visit:
 *  files from an earlier visit cannot be reached any more. */
function inboxDir(): Promise<FileSystemDirectoryHandle | null> {
  opfsRoot ??= (async () => {
    try {
      const root = await navigator.storage.getDirectory();
      await root.removeEntry('inbox', { recursive: true }).catch(() => {});
      const dir = await root.getDirectoryHandle('inbox', { create: true });
      // Needs createWritable (not in every browser yet).
      const probe = await dir.getFileHandle('probe', { create: true });
      if (typeof (probe as FileSystemFileHandle & { createWritable?: unknown }).createWritable !== 'function') return null;
      await dir.removeEntry('probe');
      return dir;
    } catch {
      return null;
    }
  })();
  return opfsRoot;
}

class BrowserInbox implements Inbox {
  private n = 0;
  private dir: FileSystemDirectoryHandle | null = null;
  constructor(private tid: string) {}

  async file(path: string, size: number): Promise<FileSink> {
    const root = await inboxDir();
    if (root && !this.dir) this.dir = await root.getDirectoryHandle(this.tid, { create: true });
    let crc = 0;
    const name = 'f' + this.n++;
    if (this.dir) {
      const handle = await this.dir.getFileHandle(name, { create: true });
      const w = await handle.createWritable();
      let pending: Uint8Array[] = [];
      let held = 0;
      const flush = async () => {
        if (!held) return;
        const all = new Uint8Array(held);
        let at = 0;
        for (const p of pending) {
          all.set(p, at);
          at += p.length;
        }
        pending = [];
        held = 0;
        await w.write(all);
      };
      return {
        async write(chunk) {
          crc = crc32(crc, chunk);
          pending.push(chunk);
          held += chunk.length;
          if (held >= 4 * 1024 * 1024) await flush();
        },
        async close() {
          await flush();
          await w.close();
          return { path, size, crc, blob: await handle.getFile() };
        },
      };
    }
    const parts: Uint8Array<ArrayBuffer>[] = [];
    return {
      async write(chunk) {
        crc = crc32(crc, chunk);
        parts.push(chunk as Uint8Array<ArrayBuffer>);
      },
      async close() {
        return { path, size, crc, blob: new Blob(parts) };
      },
    };
  }

  async finish() {
    return null;
  }

  async abort() {
    const root = await inboxDir();
    await root?.removeEntry(this.tid, { recursive: true }).catch(() => {});
  }
}

/** Puts a file in the browser's Downloads. */
export function download(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.rel = 'noopener';
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

// --- .zip without copying ----------------------------------------------------
// "Stored" (not compressed) entries, ZIP64 where sizes need it. The archive
// is a Blob made of small headers and the received files themselves, so the
// browser streams it from disk when it saves it.

export function zip(files: Saved[]): Blob {
  const parts: BlobPart[] = [];
  const central: Uint8Array<ArrayBuffer>[] = [];
  let offset = 0;
  const now = new Date();
  const time = (now.getHours() << 11) | (now.getMinutes() << 5) | (now.getSeconds() >> 1);
  const date = ((now.getFullYear() - 1980) << 9) | ((now.getMonth() + 1) << 5) | now.getDate();
  const enc = new TextEncoder();
  const BIG = 0xffffffff;
  for (const f of files) {
    const name = enc.encode(f.path);
    const big = f.size >= BIG || offset >= BIG;
    const extra = new DataView(new ArrayBuffer(big ? 20 : 0));
    if (big) {
      extra.setUint16(0, 1, true);
      extra.setUint16(2, 16, true);
      extra.setBigUint64(4, BigInt(f.size), true);
      extra.setBigUint64(12, BigInt(f.size), true);
    }
    const local = new DataView(new ArrayBuffer(30));
    local.setUint32(0, 0x04034b50, true);
    local.setUint16(4, big ? 45 : 20, true);
    local.setUint16(6, 0x0800, true);
    local.setUint16(8, 0, true);
    local.setUint16(10, time, true);
    local.setUint16(12, date, true);
    local.setUint32(14, f.crc, true);
    local.setUint32(18, big ? BIG : f.size, true);
    local.setUint32(22, big ? BIG : f.size, true);
    local.setUint16(26, name.length, true);
    local.setUint16(28, extra.byteLength, true);
    parts.push(local.buffer, name, extra.buffer, f.blob!);

    const cextra = new DataView(new ArrayBuffer(big ? 28 : 0));
    if (big) {
      cextra.setUint16(0, 1, true);
      cextra.setUint16(2, 24, true);
      cextra.setBigUint64(4, BigInt(f.size), true);
      cextra.setBigUint64(12, BigInt(f.size), true);
      cextra.setBigUint64(20, BigInt(offset), true);
    }
    const c = new DataView(new ArrayBuffer(46));
    c.setUint32(0, 0x02014b50, true);
    c.setUint16(4, 45, true);
    c.setUint16(6, big ? 45 : 20, true);
    c.setUint16(8, 0x0800, true);
    c.setUint16(10, 0, true);
    c.setUint16(12, time, true);
    c.setUint16(14, date, true);
    c.setUint32(16, f.crc, true);
    c.setUint32(20, big ? BIG : f.size, true);
    c.setUint32(24, big ? BIG : f.size, true);
    c.setUint16(28, name.length, true);
    c.setUint16(30, cextra.byteLength, true);
    c.setUint32(42, big ? BIG : offset, true);
    const entry = new Uint8Array(46 + name.length + cextra.byteLength);
    entry.set(new Uint8Array(c.buffer));
    entry.set(name, 46);
    entry.set(new Uint8Array(cextra.buffer), 46 + name.length);
    central.push(entry);
    offset += 30 + name.length + extra.byteLength + f.size;
  }
  const cdSize = central.reduce((n, e) => n + e.length, 0);
  const cdStart = offset;
  parts.push(...central);
  const z64 = files.length >= 0xffff || cdStart >= BIG || cdSize >= BIG;
  if (z64) {
    const rec = new DataView(new ArrayBuffer(56 + 20));
    rec.setUint32(0, 0x06064b50, true);
    rec.setBigUint64(4, 44n, true);
    rec.setUint16(12, 45, true);
    rec.setUint16(14, 45, true);
    rec.setBigUint64(24, BigInt(files.length), true);
    rec.setBigUint64(32, BigInt(files.length), true);
    rec.setBigUint64(40, BigInt(cdSize), true);
    rec.setBigUint64(48, BigInt(cdStart), true);
    rec.setUint32(56, 0x07064b50, true);
    rec.setBigUint64(64, BigInt(cdStart + cdSize), true);
    rec.setUint32(72, 1, true);
    parts.push(rec.buffer);
  }
  const end = new DataView(new ArrayBuffer(22));
  end.setUint32(0, 0x06054b50, true);
  end.setUint16(8, z64 ? 0xffff : files.length, true);
  end.setUint16(10, z64 ? 0xffff : files.length, true);
  end.setUint32(12, z64 ? BIG : cdSize, true);
  end.setUint32(16, z64 ? BIG : cdStart, true);
  parts.push(end.buffer);
  return new Blob(parts, { type: 'application/zip' });
}

// --- One Drop app -------------------------------------------------------------

class AppInbox implements Inbox {
  private id: Promise<number>;
  constructor(total: number) {
    this.id = invoke<number>('web_save_begin', { total });
    // Reported by the first file() call.
    this.id.catch(() => {});
  }
  async file(path: string, size: number): Promise<FileSink> {
    const file = await invoke<number>('web_save_file', { transfer: await this.id, path, size });
    let pending: Uint8Array[] = [];
    let held = 0;
    const flush = async () => {
      if (!held) return;
      const all = new Uint8Array(held);
      let at = 0;
      for (const p of pending) {
        all.set(p, at);
        at += p.length;
      }
      pending = [];
      held = 0;
      // Base64 in JSON: Android's web view has no raw-bytes IPC.
      await invoke('web_save_chunk', { file, data: b64(all) });
    };
    return {
      async write(chunk) {
        pending.push(chunk);
        held += chunk.length;
        if (held >= 1024 * 1024) await flush();
      },
      async close() {
        await flush();
        await invoke('web_save_close', { file });
        return { path, size, crc: 0 };
      },
    };
  }
  async finish() {
    return invoke<string>('web_save_end', { transfer: await this.id });
  }
  async abort() {
    await invoke('web_save_abort', { transfer: await this.id }).catch(() => {});
  }
}

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const core = await import('@tauri-apps/api/core');
  return core.invoke<T>(cmd, args);
}

export function newInbox(tid: string, total: number): Inbox {
  return inTauri ? new AppInbox(total) : new BrowserInbox(tid);
}
