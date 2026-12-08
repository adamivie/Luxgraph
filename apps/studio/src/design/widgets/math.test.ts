import { describe, expect, it, vi } from 'vitest';

import { tokens } from '../tokens';
import { litSegments, PeakHold, segmentLayout } from './meterMath';
import { dragValue, keyboardValue, snap, stepDecimals, wheelValue } from './valueRange';
import { createToastQueue, type Timers, toastDuration } from './toastQueue';
import { formatValue, parseValueInput } from './valueFormat';

const unit = { min: 0, max: 1, step: 0 };
const stepped = { min: 0, max: 100, step: 5 };

describe('slider math', () => {
  it('snaps to step and clamps', () => {
    expect(snap(12, stepped)).toBe(10);
    expect(snap(13, stepped)).toBe(15);
    expect(snap(140, stepped)).toBe(100);
    expect(snap(-1, unit)).toBe(0);
    expect(stepDecimals(0.05)).toBe(2);
  });

  it('implements the WAI-ARIA slider keys', () => {
    const k = (key: string, shiftKey = false) => keyboardValue({ key, shiftKey }, 50, stepped);
    expect(k('ArrowUp')).toBe(55);
    expect(k('ArrowLeft')).toBe(45);
    expect(k('PageUp')).toBe(100);
    expect(k('PageDown')).toBe(0);
    expect(k('Home')).toBe(0);
    expect(k('End')).toBe(100);
    expect(k('a')).toBeNull();
    const fine = keyboardValue({ key: 'ArrowUp', shiftKey: true }, 0.5, unit) ?? 0;
    const coarse = keyboardValue({ key: 'ArrowUp', shiftKey: false }, 0.5, unit) ?? 0;
    expect(fine - 0.5).toBeCloseTo((coarse - 0.5) * tokens.interaction.fineFactor, 9);
  });

  it('drags relative to the start value; fine modifier scales down', () => {
    expect(dragValue(0.5, 100, unit, 200, false)).toBeCloseTo(1, 9);
    expect(dragValue(0.5, 100, unit, 200, true)).toBeCloseTo(0.55, 9);
    expect(dragValue(0.5, -400, unit, 200, false)).toBe(0);
  });

  it('wheel up increases, wheel down decreases', () => {
    expect(wheelValue(50, -1, stepped, false)).toBe(55);
    expect(wheelValue(50, 3, stepped, false)).toBe(45);
    expect(wheelValue(50, 0, stepped, false)).toBe(50);
  });
});

describe('value entry with units', () => {
  const ms = { unit: 'ms', range: { min: 0, max: 10000, step: 1 } };
  it('parses numbers, units, conversions and decimal commas', () => {
    expect(parseValueInput('250', ms)).toBe(250);
    expect(parseValueInput('1.5s', ms)).toBe(1500);
    expect(parseValueInput(' 2,5 s ', ms)).toBe(2500);
    expect(parseValueInput('400 ms', ms)).toBe(400);
    expect(parseValueInput('1 min', { unit: 's', range: { min: 0, max: 600, step: 0 } })).toBe(60);
    expect(parseValueInput('2 kHz', { unit: 'Hz', range: { min: 0, max: 20000, step: 0 } })).toBe(2000);
    expect(parseValueInput('72 %', { unit: '%', range: { min: 0, max: 100, step: 1 } })).toBe(72);
  });

  it('rejects garbage and foreign units; clamps out of range', () => {
    expect(parseValueInput('abc', ms)).toBeNull();
    expect(parseValueInput('', ms)).toBeNull();
    expect(parseValueInput('3 px', ms)).toBeNull();
    expect(parseValueInput('99999', ms)).toBe(10000);
  });

  it('formats with fixed decimals', () => {
    expect(formatValue(1.5, 2)).toBe('1.50');
    expect(formatValue(1234.5, 0)).toBe('1235');
  });
});

describe('meter math', () => {
  it('holds the peak, then falls at the configured rate', () => {
    const p = new PeakHold(1000, 0.1);
    p.update(0.8, 0);
    expect(p.update(0.2, 500)).toBe(0.8);
    expect(p.update(0.2, 1500)).toBeCloseTo(0.7, 6); // hold over: falls 0.1/s over the 1 s since the last frame
    expect(p.update(0.2, 100000)).toBe(0.2);
    expect(p.update(0.9, 100001)).toBe(0.9);
  });

  it('lays out segments and lights them by level', () => {
    const l = segmentLayout(120, 1);
    expect(l.count).toBe(Math.floor((120 + tokens.meter.gapPx) / (tokens.meter.segmentPx + tokens.meter.gapPx)));
    expect(litSegments(0, 30)).toBe(0);
    expect(litSegments(1, 30)).toBe(30);
    expect(litSegments(0.5, 30)).toBe(15);
  });
});

describe('toast queue', () => {
  function manualTimers() {
    const pending = new Map<number, { fn: () => void; ms: number }>();
    let id = 0;
    const timers: Timers = {
      set: (fn, ms) => {
        pending.set(++id, { fn, ms });
        return id;
      },
      clear: (h) => {
        pending.delete(h as number);
      },
    };
    return {
      timers,
      pending,
      fireAll: () => {
        for (const p of [...pending.values()]) p.fn();
      },
    };
  }

  it('shows at most N, queues the rest and promotes on dismiss', () => {
    const t = manualTimers();
    const q = createToastQueue(t.timers, 2);
    const a = q.push({ severity: 'info', message: 'A' });
    q.push({ severity: 'info', message: 'B' });
    q.push({ severity: 'info', message: 'C' });
    expect(q.visible().map((x) => x.message)).toEqual(['A', 'B']);
    q.dismiss(a);
    expect(q.visible().map((x) => x.message)).toEqual(['B', 'C']);
  });

  it('coalesces by key and counts repeats', () => {
    const q = createToastQueue(manualTimers().timers);
    q.push({ severity: 'warn', message: 'Dropped frames', key: 'df' });
    q.push({ severity: 'warn', message: 'Dropped frames', key: 'df' });
    expect(q.visible()).toHaveLength(1);
    expect(q.visible()[0]?.count).toBe(2);
  });

  it('auto-dismisses by severity, pauses, never dismisses sticky', () => {
    expect(toastDuration({ severity: 'error' })).toBe(tokens.timing.toastMs.error);
    expect(toastDuration({ severity: 'info', sticky: true })).toBeNull();
    const t = manualTimers();
    const q = createToastQueue(t.timers);
    const listener = vi.fn();
    q.subscribe(listener);
    q.push({ severity: 'info', message: 'x' });
    q.push({ severity: 'error', message: 'y', sticky: true });
    q.setPaused(true);
    expect(t.pending.size).toBe(0);
    q.setPaused(false);
    t.fireAll();
    expect(q.visible().map((x) => x.message)).toEqual(['y']);
    expect(listener).toHaveBeenCalled();
  });
});
