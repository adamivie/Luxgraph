/**
 * User preferences (07 §4.9): panel layouts per mode, the engine endpoint,
 * palette recents, key overrides, visual settings. Per user and machine,
 * never in the project. Web build: IndexedDB (`luxgraph-prefs`); the desktop
 * shell will provide a Tauri-store backend with the same interface.
 *
 * {@link Prefs} loads everything once at startup (prefs are small), serves
 * synchronous reads from memory and writes through, debounced, to the
 * backend. Values are untrusted JSON: every reader validates.
 *
 * Secrets never go here (the engine token lives in the encrypted token store
 * of `@/net`, 01 §15.1).
 */

export interface PrefsBackend {
  readonly loadAll: () => Promise<ReadonlyMap<string, unknown>>;
  readonly write: (entries: ReadonlyMap<string, unknown>, removed: readonly string[]) => Promise<void>;
}

export function memoryPrefsBackend(initial: Readonly<Record<string, unknown>> = {}): PrefsBackend & {
  readonly data: Map<string, unknown>;
} {
  const data = new Map<string, unknown>(Object.entries(initial));
  return {
    data,
    loadAll: () => Promise.resolve(new Map(data)),
    write: (entries, removed) => {
      for (const [k, v] of entries) data.set(k, structuredClone(v));
      for (const k of removed) data.delete(k);
      return Promise.resolve();
    },
  };
}

const DB_NAME = 'luxgraph-prefs';
const STORE = 'prefs';

function request<T>(r: IDBRequest<T>): Promise<T> {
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
  return request(r);
}

/** IndexedDB backend (web build). */
export function indexedDbPrefsBackend(factory: IDBFactory = indexedDB): PrefsBackend {
  let db: Promise<IDBDatabase> | null = null;
  const getDb = (): Promise<IDBDatabase> => (db ??= openDb(factory));
  return {
    async loadAll() {
      const d = await getDb();
      const tx = d.transaction(STORE, 'readonly');
      const store = tx.objectStore(STORE);
      const [keys, values] = await Promise.all([request(store.getAllKeys()), request(store.getAll())]);
      const out = new Map<string, unknown>();
      keys.forEach((k, i) => {
        if (typeof k === 'string') out.set(k, values[i]);
      });
      return out;
    },
    async write(entries, removed) {
      const d = await getDb();
      const tx = d.transaction(STORE, 'readwrite');
      const store = tx.objectStore(STORE);
      for (const [k, v] of entries) store.put(v, k);
      for (const k of removed) store.delete(k);
      await new Promise<void>((resolve, reject) => {
        tx.oncomplete = () => {
          resolve();
        };
        tx.onerror = () => {
          reject(tx.error ?? new Error('IndexedDB transaction failed'));
        };
        tx.onabort = () => {
          reject(tx.error ?? new Error('IndexedDB transaction aborted'));
        };
      });
    },
  };
}

export interface PrefsOptions {
  /** Debounce for writes (ms). */
  readonly flushMs?: number;
  readonly onError?: (err: unknown) => void;
  readonly setTimer?: (cb: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
}

export class Prefs {
  private readonly values = new Map<string, unknown>();
  private readonly dirty = new Set<string>();
  private readonly removed = new Set<string>();
  private readonly listeners = new Set<(key: string) => void>();
  private timer: unknown = null;
  private flushing: Promise<void> = Promise.resolve();
  private readonly backend: PrefsBackend;
  private readonly opts: Required<Omit<PrefsOptions, 'onError'>> & {
    readonly onError: ((err: unknown) => void) | undefined;
  };

  constructor(backend: PrefsBackend, opts: PrefsOptions = {}) {
    this.backend = backend;
    this.opts = {
      flushMs: opts.flushMs ?? 300,
      onError: opts.onError,
      setTimer: opts.setTimer ?? ((cb, ms) => setTimeout(cb, ms)),
      clearTimer:
        opts.clearTimer ??
        ((h) => {
          clearTimeout(h as ReturnType<typeof setTimeout>);
        }),
    };
  }

  /** Loads all stored prefs. A failing backend leaves the defaults in place (reported via `onError`). */
  async load(): Promise<void> {
    try {
      const all = await this.backend.loadAll();
      for (const [k, v] of all) if (!this.dirty.has(k)) this.values.set(k, v);
    } catch (err) {
      this.opts.onError?.(err);
    }
  }

  /** Reads and validates a value; returns `fallback` when absent or invalid. */
  get<T>(key: string, parse: (raw: unknown) => T | undefined, fallback: T): T {
    if (!this.values.has(key)) return fallback;
    return parse(this.values.get(key)) ?? fallback;
  }

  has(key: string): boolean {
    return this.values.has(key);
  }

  set(key: string, value: unknown): void {
    this.values.set(key, value);
    this.removed.delete(key);
    this.dirty.add(key);
    this.schedule();
    this.emit(key);
  }

  delete(key: string): void {
    if (!this.values.has(key)) return;
    this.values.delete(key);
    this.dirty.delete(key);
    this.removed.add(key);
    this.schedule();
    this.emit(key);
  }

  subscribe(listener: (key: string) => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  /** Writes pending changes now (also called on `pagehide`). */
  flush(): Promise<void> {
    if (this.timer !== null) {
      this.opts.clearTimer(this.timer);
      this.timer = null;
    }
    if (this.dirty.size === 0 && this.removed.size === 0) return this.flushing;
    const entries = new Map<string, unknown>();
    for (const k of this.dirty) entries.set(k, this.values.get(k));
    const removed = [...this.removed];
    this.dirty.clear();
    this.removed.clear();
    this.flushing = this.flushing
      .then(() => this.backend.write(entries, removed))
      .catch((err: unknown) => {
        this.opts.onError?.(err);
      });
    return this.flushing;
  }

  private schedule(): void {
    if (this.timer !== null) return;
    this.timer = this.opts.setTimer(() => {
      this.timer = null;
      void this.flush();
    }, this.opts.flushMs);
  }

  private emit(key: string): void {
    for (const l of [...this.listeners]) l(key);
  }
}

// ------------------------------------------------------------------ keys and parsers

export const PREF_KEYS = {
  engineUrl: 'engine.url',
  paletteRecent: 'palette.recent',
  keyOverrides: 'keys.overrides',
  fxMode: 'view.fx',
  lastMode: 'view.lastMode',
  /** This Studio's display name (`session.set {name}`, 07 §14.5): presence, show lock, preemption. */
  displayName: 'user.displayName',
  /** Random per-browser id; its first 4 characters make the default display name. */
  instanceId: 'user.instanceId',
  /** The computer's name as the desktop shell reports it (`device_name`): "<name> Studio". */
  computerName: 'user.computerName',
  /** The web first-run "Name this Studio" prompt was answered or dismissed. */
  namePrompted: 'user.namePrompted',
  /** The floating stage preview is collapsed in this mode (07 §6.1). */
  pipCollapsed: (mode: string) => `preview.pipCollapsed:${mode}`,
  layout: (projectKey: string) => `layout:${projectKey}`,
  /** Recently used project paths on one engine (paths are engine-side). */
  recentProjects: (engineKey: string) => `projects.recent:${engineKey}`,
} as const;

/** 1–64 characters, no control characters (01 §14.2 `session.set {name}`). */
export function validateDisplayName(raw: string): { readonly name: string } | { readonly error: string } {
  const name = raw.trim();
  if (name.length === 0) return { error: 'Enter a name others will see (1–64 characters).' };
  if (Array.from(name).length > 64) return { error: 'Use at most 64 characters.' };
  // eslint-disable-next-line no-control-regex -- the check is about control characters
  if (/[\u0000-\u001f\u007f-\u009f]/.test(name)) return { error: 'Remove control characters (tabs, line breaks).' };
  return { name };
}

/** The suffix a computer name gets in the default display name ("Stage PC Studio"). */
const STUDIO_SUFFIX = ' Studio';

/**
 * The default display name: "<computer> Studio" when the desktop shell named the computer
 * ("FOH-Mac Studio"), else the browser's device name on the web ("Chrome on Linux", the same
 * name the first-run prompt suggests), else "Studio" and 4 characters of the instance id
 * ("Studio 3fa1").
 */
export function defaultDisplayName(
  instanceId: string,
  computerName: string | null = null,
  deviceName: string | null = null,
): string {
  if (computerName !== null) {
    const chars = Array.from(computerName.trim());
    const room = 64 - STUDIO_SUFFIX.length;
    const base = validateDisplayName(chars.length > room ? chars.slice(0, room).join('') : chars.join(''));
    if ('name' in base) return `${base.name}${STUDIO_SUFFIX}`;
  }
  if (deviceName !== null) {
    const device = validateDisplayName(deviceName);
    if ('name' in device) return device.name;
  }
  return `Studio ${instanceId.slice(0, 4)}`;
}

/** The instance id stored in prefs, created on first use. */
export function instanceIdOf(prefs: Prefs): string {
  const existing = prefs.get(PREF_KEYS.instanceId, parseString, '');
  if (/^[0-9a-f]{8,}$/.test(existing)) return existing;
  const bytes = new Uint8Array(8);
  crypto.getRandomValues(bytes);
  const id = [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
  prefs.set(PREF_KEYS.instanceId, id);
  return id;
}

/**
 * The default display name for this install (`defaultDisplayName` with the saved computer name
 * and, on the web, the browser's `deviceName`).
 */
export function defaultDisplayNameOf(prefs: Prefs, deviceName: string | null = null): string {
  const computer = prefs.get(PREF_KEYS.computerName, parseString, '');
  return defaultDisplayName(instanceIdOf(prefs), computer === '' ? null : computer, deviceName);
}

/** The display name to send: the saved one when valid, else the default. */
export function displayNameOf(prefs: Prefs, deviceName: string | null = null): string {
  const saved = prefs.get(PREF_KEYS.displayName, parseString, '');
  const v = validateDisplayName(saved);
  return 'name' in v ? v.name : defaultDisplayNameOf(prefs, deviceName);
}

/**
 * Whether the web first-run "Name this Studio" prompt is due: no name saved and the prompt
 * not yet answered or dismissed. The desktop names itself after the computer instead.
 */
export function needsNamePrompt(prefs: Prefs, desktop: boolean): boolean {
  if (desktop) return false;
  if (prefs.get(PREF_KEYS.namePrompted, parseBool, false)) return false;
  return !('name' in validateDisplayName(prefs.get(PREF_KEYS.displayName, parseString, '')));
}

export function parseBool(raw: unknown): boolean | undefined {
  return typeof raw === 'boolean' ? raw : undefined;
}

export function parseString(raw: unknown): string | undefined {
  return typeof raw === 'string' ? raw : undefined;
}

export function parseStringList(raw: unknown): string[] | undefined {
  return Array.isArray(raw) && raw.every((x) => typeof x === 'string') ? raw : undefined;
}

export function parseKeyOverrides(raw: unknown): Map<string, string[]> | undefined {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return undefined;
  const out = new Map<string, string[]>();
  for (const [id, keys] of Object.entries(raw)) {
    const list = parseStringList(keys);
    if (list !== undefined) out.set(id, list);
  }
  return out;
}
