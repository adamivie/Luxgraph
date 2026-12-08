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
 * The backend is asynchronous and `pagehide` cannot wait for it, so a change
 * made just before a reload or a closed tab would be lost (the engine address
 * of a connection made a moment ago, say). {@link Prefs.persistNow} writes
 * whatever the backend has not confirmed to a synchronous {@link PrefsJournal}
 * (web: `localStorage`); the next {@link Prefs.load} applies it over the
 * backend's values and drops each entry once the backend holds it.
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

/** Changes the backend has not confirmed yet: values by key, and deleted keys. */
export interface JournalContents {
  readonly entries: Readonly<Record<string, unknown>>;
  readonly removed: readonly string[];
}

/** A small synchronous store that outlives the page (see {@link Prefs.persistNow}). */
export interface PrefsJournal {
  readonly read: () => JournalContents | null;
  readonly write: (contents: JournalContents) => void;
  readonly clear: () => void;
}

function parseJournal(raw: unknown): JournalContents | null {
  if (typeof raw !== 'object' || raw === null) return null;
  const entries: unknown = Reflect.get(raw, 'entries');
  const removed: unknown = Reflect.get(raw, 'removed');
  if (typeof entries !== 'object' || entries === null || Array.isArray(entries)) return null;
  if (!Array.isArray(removed)) return null;
  return {
    entries: entries as Record<string, unknown>,
    removed: removed.filter((k): k is string => typeof k === 'string'),
  };
}

/** Web journal: one JSON value in `localStorage`. Unavailable storage (privacy mode, quota) is a no-op. */
export function localStoragePrefsJournal(
  storage: () => Storage | null = () => (typeof localStorage === 'undefined' ? null : localStorage),
  key = 'luxgraph-prefs-journal',
): PrefsJournal {
  return {
    read() {
      try {
        const text = storage()?.getItem(key) ?? null;
        return text === null ? null : parseJournal(JSON.parse(text));
      } catch {
        return null;
      }
    },
    write(contents) {
      try {
        storage()?.setItem(key, JSON.stringify(contents));
      } catch {
        // Best effort: the async backend still gets the change if the page lives long enough.
      }
    },
    clear() {
      try {
        storage()?.removeItem(key);
      } catch {
        // Nothing to clear.
      }
    },
  };
}

export function memoryPrefsJournal(): PrefsJournal & { readonly contents: () => JournalContents | null } {
  let text: string | null = null;
  return {
    contents: () => (text === null ? null : parseJournal(JSON.parse(text))),
    read: () => (text === null ? null : parseJournal(JSON.parse(text))),
    write: (c) => {
      text = JSON.stringify(c);
    },
    clear: () => {
      text = null;
    },
  };
}

/** JSON text of a value, or null when it has none (a journal only keeps what JSON can carry). */
function jsonOf(v: unknown): string | null {
  try {
    // `undefined` (and functions) have no JSON text: `stringify` returns undefined for them.
    const text = JSON.stringify(v) as string | undefined;
    return text ?? null;
  } catch {
    return null;
  }
}

export interface PrefsOptions {
  /** Debounce for writes (ms). */
  readonly flushMs?: number;
  /** Where {@link Prefs.persistNow} puts changes the backend has not confirmed. */
  readonly journal?: PrefsJournal;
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
  /** Changes handed to the backend whose write has not completed yet. */
  private readonly inFlight = new Map<string, unknown>();
  private readonly inFlightRemoved = new Set<string>();
  private readonly opts: Required<Omit<PrefsOptions, 'onError' | 'journal'>> & {
    readonly onError: ((err: unknown) => void) | undefined;
    readonly journal: PrefsJournal | undefined;
  };

  constructor(backend: PrefsBackend, opts: PrefsOptions = {}) {
    this.backend = backend;
    this.opts = {
      flushMs: opts.flushMs ?? 300,
      onError: opts.onError,
      journal: opts.journal,
      setTimer: opts.setTimer ?? ((cb, ms) => setTimeout(cb, ms)),
      clearTimer:
        opts.clearTimer ??
        ((h) => {
          clearTimeout(h as ReturnType<typeof setTimeout>);
        }),
    };
  }

  /**
   * Loads all stored prefs, then the journal of changes the last page could not
   * finish writing (they are newer than the backend's values and are written
   * through to it). A failing backend leaves the defaults in place (reported via
   * `onError`).
   */
  async load(): Promise<void> {
    try {
      const all = await this.backend.loadAll();
      for (const [k, v] of all) if (!this.dirty.has(k) && !this.removed.has(k)) this.values.set(k, v);
    } catch (err) {
      this.opts.onError?.(err);
    }
    const journal = this.opts.journal?.read() ?? null;
    if (journal === null) return;
    let replayed = false;
    for (const [k, v] of Object.entries(journal.entries)) {
      if (this.dirty.has(k) || this.removed.has(k)) continue;
      this.values.set(k, v);
      this.dirty.add(k);
      replayed = true;
    }
    for (const k of journal.removed) {
      if (this.dirty.has(k) || this.removed.has(k) || k in journal.entries) continue;
      this.values.delete(k);
      this.removed.add(k);
      replayed = true;
    }
    if (replayed) void this.flush();
    else this.opts.journal?.clear();
  }

  /**
   * For `pagehide`: writes every change the backend has not confirmed (pending
   * or in flight) to the journal synchronously, then starts the async write.
   * Whichever finishes, nothing is lost: the next {@link load} replays the
   * journal, and each completed backend write drops what it covered.
   */
  persistNow(): void {
    const journal = this.opts.journal;
    if (journal !== undefined) {
      const prev = journal.read();
      const entries: Record<string, unknown> = { ...(prev?.entries ?? {}) };
      const removed = new Set(prev?.removed ?? []);
      const put = (k: string, v: unknown): void => {
        if (jsonOf(v) === null) return;
        entries[k] = v;
        removed.delete(k);
      };
      const drop = (k: string): void => {
        Reflect.deleteProperty(entries, k);
        removed.add(k);
      };
      for (const [k, v] of this.inFlight) put(k, v);
      for (const k of this.inFlightRemoved) drop(k);
      for (const k of this.dirty) put(k, this.values.get(k));
      for (const k of this.removed) drop(k);
      if (Object.keys(entries).length > 0 || removed.size > 0) journal.write({ entries, removed: [...removed] });
    }
    void this.flush();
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
    for (const [k, v] of entries) {
      this.inFlight.set(k, v);
      this.inFlightRemoved.delete(k);
    }
    for (const k of removed) {
      this.inFlight.delete(k);
      this.inFlightRemoved.add(k);
    }
    this.flushing = this.flushing
      .then(() => this.backend.write(entries, removed))
      .then(
        () => {
          this.settle(entries, removed, true);
        },
        (err: unknown) => {
          this.settle(entries, removed, false);
          this.opts.onError?.(err);
        },
      );
    return this.flushing;
  }

  /** A backend write finished: it is no longer in flight, and on success the journal forgets what it covered. */
  private settle(entries: ReadonlyMap<string, unknown>, removed: readonly string[], ok: boolean): void {
    for (const [k, v] of entries) if (this.inFlight.get(k) === v) this.inFlight.delete(k);
    for (const k of removed) if (!this.inFlight.has(k)) this.inFlightRemoved.delete(k);
    if (!ok) {
      // Not written: back to pending (unless changed since), so the next flush retries it.
      for (const [k, v] of entries) if (!this.dirty.has(k) && this.values.get(k) === v) this.dirty.add(k);
      for (const k of removed) if (!this.values.has(k)) this.removed.add(k);
      return;
    }
    const journal = this.opts.journal;
    if (journal === undefined) return;
    const prev = journal.read();
    if (prev === null) return;
    const left: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(prev.entries))
      if (!entries.has(k) || jsonOf(entries.get(k)) !== jsonOf(v)) left[k] = v;
    const leftRemoved = prev.removed.filter((k) => !removed.includes(k));
    if (Object.keys(left).length === 0 && leftRemoved.length === 0) journal.clear();
    else journal.write({ entries: left, removed: leftRemoved });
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
