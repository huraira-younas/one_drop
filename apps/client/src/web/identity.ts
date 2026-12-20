// A browser's lasting identity: an ECDSA P-256 key pair kept in IndexedDB.
// The private key cannot be read back out (non-extractable). A device's id is
// the start of the SHA-256 of its public key, and over a connection each side
// signs both ends' DTLS fingerprints, so an id cannot be claimed by anyone
// else: "trusted" means this exact browser or app.

import { b64, enc, sha256Hex, storeKey, unb64 } from './util';

export interface Identity {
  id: string;
  spki: Uint8Array;
  key: CryptoKey;
}

const ALG = { name: 'ECDSA', namedCurve: 'P-256' } as const;
const SIGN = { name: 'ECDSA', hash: 'SHA-256' } as const;

function openDb(): Promise<IDBDatabase> {
  return new Promise((ok, fail) => {
    const req = indexedDB.open(storeKey('keys'), 1);
    req.onupgradeneeded = () => req.result.createObjectStore('keys');
    req.onsuccess = () => ok(req.result);
    req.onerror = () => fail(req.error);
  });
}

function tx<T>(db: IDBDatabase, mode: IDBTransactionMode, run: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  return new Promise((ok, fail) => {
    const req = run(db.transaction('keys', mode).objectStore('keys'));
    req.onsuccess = () => ok(req.result);
    req.onerror = () => fail(req.error);
  });
}

export const idOf = (spki: Uint8Array) => sha256Hex(spki).slice(0, 32);

export async function loadIdentity(): Promise<Identity> {
  let pair: CryptoKeyPair | undefined;
  let db: IDBDatabase | null = null;
  try {
    db = await openDb();
    pair = await tx<CryptoKeyPair | undefined>(db, 'readonly', (s) => s.get('device'));
  } catch {
    // No IndexedDB (some private windows): a new identity for this visit.
  }
  if (!pair) {
    pair = (await crypto.subtle.generateKey(ALG, false, ['sign', 'verify'])) as CryptoKeyPair;
    if (db) await tx(db, 'readwrite', (s) => s.put(pair, 'device')).catch(() => {});
  }
  const spki = new Uint8Array(await crypto.subtle.exportKey('spki', pair.publicKey));
  return { id: idOf(spki), spki, key: pair.privateKey };
}

/** What each end signs: the two DTLS fingerprints in a fixed order, so the
 *  proof only works on this one connection, and who signs it for whom, so
 *  it cannot be sent back to its signer. */
export const proofText = (fingerprints: string[], signer: string, verifier: string) =>
  enc.encode(`onedrop-web-proof-v2\n${[...fingerprints].sort().join('\n')}\n${signer}\n${verifier}`);

export async function sign(me: Identity, data: Uint8Array<ArrayBuffer>): Promise<string> {
  return b64(new Uint8Array(await crypto.subtle.sign(SIGN, me.key, data)));
}

/** The id the proof belongs to, or null when it does not check out. */
export async function verify(spkiB64: string, sigB64: string, data: Uint8Array<ArrayBuffer>): Promise<string | null> {
  try {
    const spki = unb64(spkiB64);
    const key = await crypto.subtle.importKey('spki', spki, ALG, false, ['verify']);
    return (await crypto.subtle.verify(SIGN, key, unb64(sigB64), data)) ? idOf(spki) : null;
  } catch {
    return null;
  }
}
