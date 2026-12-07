import { afterEach, describe, expect, it } from 'vitest';

import {
  FrameTimeMonitor,
  getFxMode,
  getPalette,
  isReducedMotion,
  setFxMode,
  setMotionSetting,
  setPalette,
} from './fx';

afterEach(() => {
  setFxMode('normal');
  setMotionSetting('system');
  setPalette('default');
});

describe('fx settings', () => {
  it('reflects low-FX, reduced motion and the CVD palette on <html>', () => {
    setFxMode('low');
    expect(document.documentElement.dataset['fx']).toBe('low');
    expect(getFxMode()).toBe('low');
    setMotionSetting('reduced');
    expect(isReducedMotion()).toBe(true);
    setPalette('cvd');
    expect(getPalette()).toBe('cvd');
    setFxMode('normal');
    expect(document.documentElement.hasAttribute('data-fx')).toBe(false);
  });
});

describe('FrameTimeMonitor (07 §7.6)', () => {
  const run = (m: FrameTimeMonitor, dt: number, untilMs: number, from = 0): number | null => {
    for (let t = from; t <= untilMs; t += dt) if (m.frame(t)) return t;
    return null;
  };

  it('stays off at 60 fps', () => {
    expect(run(new FrameTimeMonitor(), 16.7, 20000)).toBeNull();
  });

  it('switches once after p95 > 20 ms for 5 s', () => {
    const m = new FrameTimeMonitor();
    const at = run(m, 25, 20000);
    expect(at).not.toBeNull();
    expect(at ?? 0).toBeGreaterThanOrEqual(5000);
    expect(at ?? 0).toBeLessThan(5200);
    expect(run(m, 25, 40000, 20025)).toBeNull();
  });

  it('ignores long gaps (background tab)', () => {
    const m = new FrameTimeMonitor();
    expect(run(m, 1500, 60000)).toBeNull();
  });
});
