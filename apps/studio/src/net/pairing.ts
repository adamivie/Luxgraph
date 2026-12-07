/**
 * Web-build authentication (07 §2.3, 01 §15.3): device pairing and token
 * storage.
 *
 * - `pairDevice` exchanges a 6-digit pairing code for a device token via
 *   `POST /api/v1/pair {code, device_name}` (single-use code; the token is
 *   returned once).
 * - `IndexedDbTokenStore` keeps the token in IndexedDB, encrypted with AES-GCM
 *   under a non-extractable WebCrypto key that lives in the same database. This
 *   protects against casual exfiltration (copying the DB files or reading
 *   storage from devtools yields ciphertext and an unusable key handle), not
 *   against code running in a compromised browser profile — documented per
 *   07 §2.3. The token never goes into a URL, `localStorage` or logs.
 */

import { isRecord } from './protocol';

/** Where the client keeps its credential. */
export interface TokenStore {
  readonly load: () => Promise<string | null>;
  readonly save: (token: string) => Promise<void>;
  readonly clear: () => Promise<void>;
}

/** In-memory store (desktop: the token comes from the Tauri shell per session; tests). */
export function memoryTokenStore(initial: string | null = null): TokenStore {
  let token = initial;
  return {
    load: () => Promise.resolve(token),
    save: (t) => {
      token = t;
      return Promise.resolve();
    },
    clear: () => {
      token = null;
      return Promise.resolve();
    },
  };
}

export const PAIRING_CODE_RE = /^\d{6}$/;

export class PairingError extends Error {
  readonly status: number | null;
  readonly reason: 'invalid_code' | 'rejected' | 'locked_out' | 'network' | 'bad_response';
  constructor(reason: PairingError['reason'], message: string, status: number | null = null) {
    super(message);
    this.name = 'PairingError';
    this.reason = reason;
    this.status = status;
  }
}

/** The engine's HTTP origin for a `ws[s]://host:port/ws` endpoint. */
export function httpOriginForWs(wsUrl: string): string {
  const u = new URL(wsUrl);
  u.protocol = u.protocol === 'wss:' ? 'https:' : 'http:';
  return u.origin;
}

export type FetchLike = (input: string, init: RequestInit) => Promise<Response>;

/**
 * Exchanges a pairing code for a device token (01 §15.3). Throws
 * {@link PairingError}; never logs the code or the token.
 */
export async function pairDevice(
  wsUrl: string,
  code: string,
  deviceName: string,
  fetchFn: FetchLike = (input, init) => fetch(input, init),
): Promise<string> {
  const trimmed = code.replace(/\s+/g, '');
  if (!PAIRING_CODE_RE.test(trimmed)) throw new PairingError('invalid_code', 'The pairing code has 6 digits.');
  let res: Response;
  try {
    res = await fetchFn(`${httpOriginForWs(wsUrl)}/api/v1/pair`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code: trimmed, device_name: deviceName }),
      credentials: 'omit',
      cache: 'no-store',
    });
  } catch {
    throw new PairingError('network', 'Could not reach the engine.');
  }
  if (res.status === 429) throw new PairingError('locked_out', 'Too many attempts. Try again in 10 minutes.', 429);
  if (!res.ok) throw new PairingError('rejected', 'The code was not accepted (wrong or expired).', res.status);
  let body: unknown;
  try {
    body = await res.json();
  } catch {
    throw new PairingError('bad_response', 'The engine sent an invalid reply.', res.status);
  }
  const token = isRecord(body) ? body['token'] : undefined;
  if (typeof token !== 'string' || token.length === 0) {
    throw new PairingError('bad_response', 'The engine reply has no token.', res.status);
  }
  return token;
}

const DB_NAME = 'luxgraph-auth';
const STORE = 'kv';
const KEY_ID = 'device-key';

function req<T>(r: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    r.onsuccess = () => {
      resolve(r.result);
    };
    r.onerror = () => {
      reject(r.error ?? new Error('IndexedDB request failed'));
    };
  });
}

function openDb(factory: IDBFactory): Promise<IDBDatabase> {
  const r = factory.open(DB_NAME, 1);
  r.onupgradeneeded = () => {
    if (!r.result.objectStoreNames.contains(STORE)) r.result.createObjectStore(STORE);
  };
  return req(r);
}

interface SealedToken {
  readonly iv: Uint8Array<ArrayBuffer>;
  readonly data: ArrayBuffer;
}

/** Tag check rather than `instanceof`: structured-cloned values may come from another realm. */
function hasTag(v: unknown, tag: string): boolean {
  return Object.prototype.toString.call(v) === `[object ${tag}]`;
}

function isSealed(v: unknown): v is SealedToken {
  return isRecord(v) && hasTag(v['iv'], 'Uint8Array') && hasTag(v['data'], 'ArrayBuffer');
}

/** Structural check: `instanceof CryptoKey` fails across realms (workers, test environments). */
function isCryptoKey(v: unknown): v is CryptoKey {
  return isRecord(v) && isRecord(v['algorithm']) && Array.isArray(v['usages']) && typeof v['extractable'] === 'boolean';
}

/**
 * Token store for the web build. `slot` separates engines (one token per
 * engine origin).
 */
export function indexedDbTokenStore(
  slot: string,
  factory: IDBFactory = indexedDB,
  subtle: SubtleCrypto = crypto.subtle,
  random: (a: Uint8Array<ArrayBuffer>) => Uint8Array<ArrayBuffer> = (a) => crypto.getRandomValues(a),
): TokenStore {
  const tokenKey = `token:${slot}`;

  const withStore = async <T>(mode: IDBTransactionMode, fn: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> => {
    const db = await openDb(factory);
    try {
      return await req(fn(db.transaction(STORE, mode).objectStore(STORE)));
    } finally {
      db.close();
    }
  };

  const deviceKey = async (): Promise<CryptoKey> => {
    const existing = await withStore('readonly', (s) => s.get(KEY_ID) as IDBRequest<unknown>);
    if (isCryptoKey(existing)) return existing;
    const key = await subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);
    await withStore('readwrite', (s) => s.put(key, KEY_ID));
    return key;
  };

  return {
    async load() {
      const sealed = await withStore('readonly', (s) => s.get(tokenKey) as IDBRequest<unknown>);
      if (!isSealed(sealed)) return null;
      try {
        const plain = await subtle.decrypt({ name: 'AES-GCM', iv: sealed.iv }, await deviceKey(), sealed.data);
        return new TextDecoder().decode(plain);
      } catch {
        // Key rotated or data corrupted: the token is unusable; forget it so pairing is offered.
        await withStore('readwrite', (s) => s.delete(tokenKey));
        return null;
      }
    },
    async save(token) {
      const iv = random(new Uint8Array(12));
      const data = await subtle.encrypt({ name: 'AES-GCM', iv }, await deviceKey(), new TextEncoder().encode(token));
      const sealed: SealedToken = { iv, data };
      await withStore('readwrite', (s) => s.put(sealed, tokenKey));
    },
    async clear() {
      await withStore('readwrite', (s) => s.delete(tokenKey));
    },
  };
}
