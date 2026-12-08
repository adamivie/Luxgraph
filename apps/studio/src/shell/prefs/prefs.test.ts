import { describe, expect, it, vi } from 'vitest';

import {
  defaultDisplayName,
  displayNameOf,
  localStoragePrefsJournal,
  memoryPrefsBackend,
  memoryPrefsJournal,
  needsNamePrompt,
  parseKeyOverrides,
  parseString,
  parseStringList,
  PREF_KEYS,
  Prefs,
  type PrefsBackend,
  validateDisplayName,
} from './prefs';

function manualTimer() {
  let pending: (() => void) | null = null;
  return {
    setTimer: (cb: () => void) => {
      pending = cb;
      return 1;
    },
    clearTimer: () => {
      pending = null;
    },
    fire: () => {
      const cb = pending;
      pending = null;
      cb?.();
    },
    get armed() {
      return pending !== null;
    },
  };
}

describe('Prefs', () => {
  it('loads stored values and validates them on read', async () => {
    const backend = memoryPrefsBackend({ 'engine.url': 'ws://a/ws', 'palette.recent': [1, 2] });
    const prefs = new Prefs(backend);
    await prefs.load();
    expect(prefs.get('engine.url', parseString, '')).toBe('ws://a/ws');
    // Invalid stored data falls back.
    expect(prefs.get('palette.recent', parseStringList, ['x'])).toEqual(['x']);
    expect(prefs.get('missing', parseString, 'fallback')).toBe('fallback');
  });

  it('debounces writes and flushes them in one batch', async () => {
    const backend = memoryPrefsBackend();
    const write = vi.spyOn(backend, 'write');
    const timer = manualTimer();
    const prefs = new Prefs(backend, timer);
    const seen: string[] = [];
    prefs.subscribe((k) => seen.push(k));
    prefs.set('a', 1);
    prefs.set('b', { x: [1] });
    prefs.set('a', 2);
    expect(seen).toEqual(['a', 'b', 'a']);
    expect(write).not.toHaveBeenCalled();
    expect(timer.armed).toBe(true);
    timer.fire();
    await prefs.flush();
    expect(write).toHaveBeenCalledTimes(1);
    expect(backend.data.get('a')).toBe(2);
    expect(backend.data.get('b')).toEqual({ x: [1] });

    prefs.delete('a');
    await prefs.flush();
    expect(backend.data.has('a')).toBe(false);
  });

  it('keeps local changes made before load completes', async () => {
    const backend = memoryPrefsBackend({ k: 'stored' });
    const prefs = new Prefs(backend, manualTimer());
    prefs.set('k', 'local');
    await prefs.load();
    expect(prefs.get('k', parseString, '')).toBe('local');
  });

  it('survives a failing backend (defaults, errors reported)', async () => {
    const onError = vi.fn();
    const failing: PrefsBackend = {
      loadAll: () => Promise.reject(new Error('blocked')),
      write: () => Promise.reject(new Error('quota')),
    };
    const prefs = new Prefs(failing, { ...manualTimer(), onError });
    await prefs.load();
    prefs.set('x', 1);
    await prefs.flush();
    expect(onError).toHaveBeenCalledTimes(2);
    expect(prefs.get('x', (v) => (typeof v === 'number' ? v : undefined), 0)).toBe(1);
  });

  it('keeps a change made just before the page goes away (07 §4.9 journal)', async () => {
    // A backend whose write never completes: the page is unloading.
    const stored = memoryPrefsBackend({ 'user.displayName': 'FOH desk' });
    const hung: PrefsBackend = { loadAll: stored.loadAll, write: () => new Promise<void>(() => undefined) };
    const journal = memoryPrefsJournal();
    const page1 = new Prefs(hung, { ...manualTimer(), journal });
    await page1.load();
    page1.set('engine.url', 'ws://desk:7700/ws');
    page1.delete('user.displayName');
    page1.persistNow();
    expect(journal.contents()).toEqual({
      entries: { 'engine.url': 'ws://desk:7700/ws' },
      removed: ['user.displayName'],
    });

    // Next page: the journal wins over the backend and is written through, then dropped.
    const write = vi.spyOn(stored, 'write');
    const page2 = new Prefs(stored, { ...manualTimer(), journal });
    await page2.load();
    expect(page2.get('engine.url', parseString, '')).toBe('ws://desk:7700/ws');
    expect(page2.has('user.displayName')).toBe(false);
    await page2.flush();
    expect(write).toHaveBeenCalledTimes(1);
    expect(stored.data.get('engine.url')).toBe('ws://desk:7700/ws');
    expect(stored.data.has('user.displayName')).toBe(false);
    expect(journal.contents()).toBeNull();
  });

  it('journals writes still in flight, and a completed write drops only what it covered', async () => {
    const stored = memoryPrefsBackend();
    const waiting: (() => void)[] = [];
    const slow: PrefsBackend = {
      loadAll: stored.loadAll,
      write: (entries, removed) =>
        new Promise<void>((resolve) => {
          waiting.push(() => {
            void stored.write(entries, removed).then(resolve);
          });
        }),
    };
    // Completes the next write once the backend has been asked for it.
    const release = async (): Promise<void> => {
      await vi.waitFor(() => {
        expect(waiting.length).toBeGreaterThan(0);
      });
      waiting.shift()?.();
    };
    const journal = memoryPrefsJournal();
    const prefs = new Prefs(slow, { ...manualTimer(), journal });
    await prefs.load();
    prefs.set('a', 1);
    const first = prefs.flush(); // `a` is in flight.
    prefs.set('b', 2); // `b` is pending.
    prefs.persistNow(); // journals both; starts writing `b` behind `a`.
    expect(journal.contents()).toEqual({ entries: { a: 1, b: 2 }, removed: [] });
    await release();
    await first;
    expect(journal.contents()).toEqual({ entries: { b: 2 }, removed: [] });
    await release();
    await prefs.flush();
    expect(journal.contents()).toBeNull();
    expect(stored.data.get('b')).toBe(2);
  });

  it('retries a failed write on the next flush and leaves an empty journal alone', async () => {
    const stored = memoryPrefsBackend();
    let fail = true;
    const flaky: PrefsBackend = {
      loadAll: stored.loadAll,
      write: (entries, removed) => (fail ? Promise.reject(new Error('busy')) : stored.write(entries, removed)),
    };
    const onError = vi.fn();
    const journal = memoryPrefsJournal();
    const prefs = new Prefs(flaky, { ...manualTimer(), journal, onError });
    await prefs.load();
    prefs.persistNow();
    expect(journal.contents()).toBeNull();
    prefs.set('k', 'v');
    await prefs.flush();
    expect(onError).toHaveBeenCalledTimes(1);
    fail = false;
    await prefs.flush();
    expect(stored.data.get('k')).toBe('v');
  });

  it('keeps the journal in localStorage, ignoring malformed or unavailable storage', () => {
    const items = new Map<string, string>();
    const storage = {
      getItem: (k: string) => items.get(k) ?? null,
      setItem: (k: string, v: string) => {
        items.set(k, v);
      },
      removeItem: (k: string) => {
        items.delete(k);
      },
    } as unknown as Storage;
    const journal = localStoragePrefsJournal(() => storage, 'j');
    expect(journal.read()).toBeNull();
    journal.write({ entries: { a: [1] }, removed: ['b'] });
    expect(journal.read()).toEqual({ entries: { a: [1] }, removed: ['b'] });
    items.set('j', '{"entries":[],"removed":[]}');
    expect(journal.read()).toBeNull();
    items.set('j', 'not json');
    expect(journal.read()).toBeNull();
    journal.clear();
    expect(items.has('j')).toBe(false);
    const none = localStoragePrefsJournal(() => null);
    none.write({ entries: { a: 1 }, removed: [] });
    expect(none.read()).toBeNull();
  });

  it('parses key overrides, dropping malformed entries', () => {
    expect(parseKeyOverrides({ 'edit.undo': ['Mod+U'], bad: [3], other: 'x' })).toEqual(
      new Map([['edit.undo', ['Mod+U']]]),
    );
    expect(parseKeyOverrides([])).toBeUndefined();
  });
});

describe('display name (07 §14.5)', () => {
  it('accepts 1–64 characters without control characters', () => {
    expect(validateDisplayName('  FOH desk ')).toEqual({ name: 'FOH desk' });
    expect(validateDisplayName('')).toHaveProperty('error');
    expect(validateDisplayName('a'.repeat(64))).toEqual({ name: 'a'.repeat(64) });
    expect(validateDisplayName('a'.repeat(65))).toHaveProperty('error');
    expect(validateDisplayName('é😀'.repeat(32))).toEqual({ name: 'é😀'.repeat(32) });
    expect(validateDisplayName('tab\there')).toHaveProperty('error');
  });

  it('defaults to "Studio" and 4 characters of a stable instance id', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    const name = displayNameOf(prefs);
    expect(name).toMatch(/^Studio [0-9a-f]{4}$/);
    expect(displayNameOf(prefs)).toBe(name);
    expect(defaultDisplayName('3fa1c0de')).toBe('Studio 3fa1');
    prefs.set(PREF_KEYS.displayName, 'Lighting');
    expect(displayNameOf(prefs)).toBe('Lighting');
  });

  it('defaults to "<computer> Studio" once the desktop shell named the computer', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    prefs.set(PREF_KEYS.computerName, 'FOH-Mac');
    expect(displayNameOf(prefs)).toBe('FOH-Mac Studio');
    expect(defaultDisplayName('3fa1c0de', 'Stage PC')).toBe('Stage PC Studio');
    // Unusable computer names fall back to the instance id; long ones keep the suffix.
    expect(defaultDisplayName('3fa1c0de', '  ')).toBe('Studio 3fa1');
    expect(defaultDisplayName('3fa1c0de', 'bad\nname')).toBe('Studio 3fa1');
    // On the web: the browser's device name, as the first-run prompt suggests (M1c-C1 polish).
    expect(defaultDisplayName('3fa1c0de', null, 'Chrome on Linux')).toBe('Chrome on Linux');
    expect(defaultDisplayName('3fa1c0de', 'Stage PC', 'Chrome on Linux')).toBe('Stage PC Studio');
    expect(defaultDisplayName('3fa1c0de', null, '  ')).toBe('Studio 3fa1');
    const long = defaultDisplayName('3fa1c0de', 'x'.repeat(80));
    expect(Array.from(long)).toHaveLength(64);
    expect(long.endsWith('x Studio')).toBe(true);
    prefs.set(PREF_KEYS.displayName, 'Lighting');
    expect(displayNameOf(prefs)).toBe('Lighting');
  });

  it('asks for a name on the web until one is saved or the prompt is dismissed', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    expect(needsNamePrompt(prefs, false)).toBe(true);
    expect(needsNamePrompt(prefs, true)).toBe(false);
    prefs.set(PREF_KEYS.displayName, 'FOH');
    expect(needsNamePrompt(prefs, false)).toBe(false);
    prefs.delete(PREF_KEYS.displayName);
    prefs.set(PREF_KEYS.namePrompted, true);
    expect(needsNamePrompt(prefs, false)).toBe(false);
  });
});
