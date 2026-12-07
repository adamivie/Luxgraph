/**
 * Web-build authentication (07 §2.3, 01 §15.3): device pairing and token
 * storage.
 *
 * - `pairDevice` exchanges a 6-digit pairing code for a device token via
 *   `POST /api/v1/pair {code, device_name}` (single-use code; the token is
 *   returned once).
 * - `requestLocalSession` asks the engine that served this page for a session
 *   token (`POST /api/v1/pair/local`): granted only to a same-origin page on
 *   the engine's machine running as the engine's OS user, so the Studio opened
 *   by `lux-engine studio` connects with no code and no token copying.
 * - `autoTokenStore` wraps a store with both: the session token lives in
 *   memory only (it dies with the engine; a restarted engine grants a new one),
 *   a launch-link code (`#pair=123456`) is redeemed once for a stored token.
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
  /**
   * Obtains a credential without asking the user (a local browser session, a
   * launch-link pairing code), stores it and returns it; null when none can be
   * had (the pairing screen follows). Called when `load` has nothing and after
   * the engine refused the stored token.
   */
  readonly acquire?: () => Promise<string | null>;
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

/** `POST /api/v1/pair` / `pair/local` result (`lux-api` `proto::PairResult`). */
export interface PairResult {
  /** Bearer token for `session.hello` / REST. */
  readonly token: string;
  /** Role the token grants. */
  readonly role: string;
  /** `true`: a session token (valid until the engine stops); `false`: a device token to keep. */
  readonly session: boolean;
}

export function isPairResult(v: unknown): v is PairResult {
  return (
    isRecord(v) &&
    typeof v['token'] === 'string' &&
    v['token'].length > 0 &&
    typeof v['role'] === 'string' &&
    typeof v['session'] === 'boolean'
  );
}

/**
 * Asks the engine for a local browser session (`POST /api/v1/pair/local`,
 * 01 §15.3). Returns null when the engine declines (403: not the engine's
 * machine or OS user, local sessions off; 400: auth disabled) or cannot be
 * reached; never logs the token.
 */
export async function requestLocalSession(
  wsUrl: string,
  deviceName: string,
  fetchFn: FetchLike = (input, init) => fetch(input, init),
): Promise<PairResult | null> {
  let res: Response;
  try {
    res = await fetchFn(`${httpOriginForWs(wsUrl)}/api/v1/pair/local`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ device_name: deviceName }),
      credentials: 'omit',
      cache: 'no-store',
    });
  } catch {
    return null;
  }
  if (!res.ok) return null;
  try {
    const body: unknown = await res.json();
    return isPairResult(body) ? body : null;
  } catch {
    return null;
  }
}

/** Reads and removes a launch-link pairing code (`#pair=123456`) from a URL fragment. */
export function takeLaunchCode(hash: string): { readonly code: string | null; readonly rest: string } {
  const params = new URLSearchParams(hash.startsWith('#') ? hash.slice(1) : hash);
  const code = params.get('pair');
  params.delete('pair');
  const rest = params.toString();
  return { code: code !== null && PAIRING_CODE_RE.test(code) ? code : null, rest: rest === '' ? '' : `#${rest}` };
}

export interface AutoTokenOptions {
  /** `ws[s]://host:port/ws` of the engine. */
  readonly wsUrl: string;
  /** The page's origin: local sessions are only asked from the engine that served the page. */
  readonly pageOrigin: string | null;
  /** Name shown in the engine's token list. */
  readonly deviceName: string;
  /** A single-use launch-link code, redeemed at most once. */
  readonly launchCode?: string | null;
  readonly fetch?: FetchLike;
  /** Failures worth telling the user about (a launch code that was refused). */
  readonly onError?: (message: string) => void;
}

/**
 * Wraps `base` (the stored device token) with credentials obtained without
 * the user: a launch-link code (redeemed once, the device token is stored in
 * `base`), else a local session token kept in memory.
 */
export function autoTokenStore(base: TokenStore, o: AutoTokenOptions): TokenStore {
  let session: string | null = null;
  let launchCode = o.launchCode ?? null;
  const sameOrigin = o.pageOrigin !== null && httpOriginForWs(o.wsUrl) === o.pageOrigin;
  return {
    load: async () => session ?? (await base.load()),
    save: (token) => base.save(token),
    clear: async () => {
      session = null;
      await base.clear();
    },
    acquire: async () => {
      const code = launchCode;
      launchCode = null;
      if (code !== null) {
        try {
          const token = await pairDevice(o.wsUrl, code, o.deviceName, o.fetch);
          await base.save(token);
          return token;
        } catch (err) {
          o.onError?.(err instanceof PairingError ? `Launch link: ${err.message}` : 'Launch link: pairing failed.');
        }
      }
      if (!sameOrigin) return null;
      const local = await requestLocalSession(o.wsUrl, o.deviceName, o.fetch);
      if (local === null) return null;
      if (local.session) session = local.token;
      else await base.save(local.token);
      return local.token;
    },
  };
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
