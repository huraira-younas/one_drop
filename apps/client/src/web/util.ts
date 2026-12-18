// Small helpers shared by the browser transport.

import { sha256 } from '@noble/hashes/sha2.js';
import { bytesToHex } from '@noble/hashes/utils.js';

export const enc = new TextEncoder();
export const dec = new TextDecoder();

export const hex = bytesToHex;

export function sha256Hex(text: string | Uint8Array): string {
  return hex(sha256(typeof text === 'string' ? enc.encode(text) : text));
}

export function b64(bytes: Uint8Array): string {
  // Built in on newer engines, and much faster for big pieces.
  const native = (bytes as Uint8Array & { toBase64?: () => string }).toBase64;
  if (native) return native.call(bytes);
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

export function unb64(text: string): Uint8Array<ArrayBuffer> {
  const s = atob(text);
  const out = new Uint8Array(s.length);
  for (let i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
  return out;
}

export function randomHex(bytes: number): string {
  return hex(crypto.getRandomValues(new Uint8Array(bytes)));
}

/** Storage keys. `?as=2` in the address gives a tab its own identity, so
 *  two tabs of one browser can be tested against each other. */
const ns = (() => {
  const as = new URLSearchParams(location.search).get('as');
  return as && /^[\w-]{1,16}$/.test(as) ? `onedrop.${as}.` : 'onedrop.';
})();
export const storeKey = (k: string) => ns + k;

export function load<T>(k: string, fallback: T): T {
  try {
    const v = localStorage.getItem(storeKey(k));
    return v === null ? fallback : (JSON.parse(v) as T);
  } catch {
    return fallback;
  }
}

export function save(k: string, v: unknown) {
  try {
    localStorage.setItem(storeKey(k), JSON.stringify(v));
  } catch {
    // Private mode or full storage: settings last for this visit only.
  }
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** A name or label from another device, safe to show: no control,
 *  direction-changing or invisible characters, spaces tidied, `max` long. */
export function cleanLabel(text: unknown, max = 60): string {
  return String(text ?? '')
    .replace(/[\u0000-\u001f\u007f-\u009f\u00ad\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufeff\ufff9-\ufffb]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, max);
}
