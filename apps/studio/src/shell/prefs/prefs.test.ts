import { describe, expect, it, vi } from 'vitest';

import {
  defaultDisplayName,
  displayNameOf,
  memoryPrefsBackend,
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
