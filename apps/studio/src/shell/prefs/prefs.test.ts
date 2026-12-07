import { describe, expect, it, vi } from 'vitest';

import { memoryPrefsBackend, parseKeyOverrides, parseString, parseStringList, Prefs, type PrefsBackend } from './prefs';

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
