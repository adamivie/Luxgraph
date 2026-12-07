import { describe, expect, it } from 'vitest';

import { parseColor, rgbToOklch } from '../color';
import { tokens } from '../tokens';
import {
  activityIntensity,
  formatIntensity,
  glowFromCss,
  glowFromLinear,
  glowProperties,
  playingIntensity,
  pulseIntensity,
  tonemap,
} from './glow';
import { GlowDriver, type GlowSample, type GlowTarget } from './GlowDriver';

describe('glow math (07 §7.4)', () => {
  it('tonemaps HDR colours and reports the overflow', () => {
    const t = tonemap([2, 1, 0.5]);
    expect(t.hdr).toBe(true);
    expect(t.overflow).toBeCloseTo(1, 6);
    expect(t.rgb[0]).toBeCloseTo(1, 6);
    expect(tonemap([0.5, 0.5, 0.5]).hdr).toBe(false);
    expect(tonemap([99, 0, 0]).overflow).toBe(tokens.glow.hdr.overflowCap);
  });

  it('boosts intensity for HDR and clamps to [0, 1]', () => {
    expect(glowFromLinear([4, 0, 0], 0.5).intensity).toBeCloseTo(0.5 + tokens.glow.hdr.boostMax, 6);
    expect(glowFromLinear([1, 0, 0], 3).intensity).toBe(1);
    expect(glowFromLinear([1, 0, 0], -1).intensity).toBe(0);
  });

  it('floors the core lightness and marks near-black content hollow', () => {
    const dark = glowFromCss('#020203', 1);
    expect(dark.hollow).toBe(true);
    const core = rgbToOklch([dark.rgb[0] / 255, dark.rgb[1] / 255, dark.rgb[2] / 255]);
    expect(core.l).toBeGreaterThanOrEqual(tokens.glow.minCoreL - 0.01);
    expect(glowFromCss(tokens.color.content[0], 1).hollow).toBe(false);
  });

  it('drops stale data to idle', () => {
    const s = glowFromCss('#7CF3FF', 1, true);
    expect(s.stale).toBe(true);
    expect(s.intensity).toBe(tokens.glow.level.idle);
  });

  it('writes rgb channels and a 3-decimal intensity', () => {
    const props = glowProperties(glowFromCss('#FF0000', 0.123456));
    expect(props).toEqual([
      ['--glow-r', '255'],
      ['--glow-g', '0'],
      ['--glow-b', '0'],
      ['--glow-i', '0.123'],
    ]);
    expect(formatIntensity(2)).toBe('1.000');
    expect(parseColor('#FF0000').alpha).toBe(1);
  });

  it('pulses armed/recording on wall time, queued phase-locked to the beat', () => {
    const armed = tokens.glow.pulse.armed;
    expect(pulseIntensity('armed', { timeMs: 0 })).toBeCloseTo(armed.min, 6);
    expect(pulseIntensity('armed', { timeMs: 500 / armed.hz })).toBeCloseTo(armed.max, 6);
    const q = tokens.glow.pulse.queued;
    expect(pulseIntensity('queued', { timeMs: 0, beat: 0 })).toBe(q.max);
    expect(pulseIntensity('queued', { timeMs: 0, beat: 0.9 })).toBe(q.min);
    expect(pulseIntensity('queued', { timeMs: 0, beat: 1.9, gridBeats: 2 })).toBe(q.min);
    expect(pulseIntensity('queued', { timeMs: 0, beat: 2.1, gridBeats: 2 })).toBe(q.max);
  });

  it('replaces pulses with a steady level under reduced motion', () => {
    for (const kind of ['armed', 'recording', 'bta', 'queued'] as const) {
      const a = pulseIntensity(kind, { timeMs: 0, beat: 0.9, reducedMotion: true });
      const b = pulseIntensity(kind, { timeMs: 333, beat: 0.2, reducedMotion: true });
      expect(a).toBe(b);
    }
  });

  it('flashes activity then decays to idle; playing scales with the strip mean', () => {
    const { holdMs, decayMs } = tokens.glow.pulse.activity;
    expect(activityIntensity(0)).toBe(1);
    expect(activityIntensity(holdMs + decayMs / 2)).toBeLessThan(1);
    expect(activityIntensity(holdMs + decayMs)).toBe(tokens.glow.level.idle);
    expect(playingIntensity(0)).toBeCloseTo(tokens.glow.level.playing * 0.3, 6);
    expect(playingIntensity(0.8)).toBeCloseTo(tokens.glow.level.playing, 6);
  });
});

function fakeTarget() {
  const writes: [string, string][] = [];
  const attrs = new Map<string, boolean>();
  const target: GlowTarget = {
    style: {
      setProperty: (name: string, value: string | null) => {
        writes.push([name, value ?? '']);
      },
    },
    toggleAttribute: (name: string, force?: boolean) => {
      attrs.set(name, force === true);
      return force === true;
    },
  };
  return { target, writes, attrs };
}

function fakeScheduler() {
  const queue = new Map<number, (now: number) => void>();
  let next = 1;
  return {
    scheduler: {
      request: (cb: (now: number) => void) => {
        queue.set(next, cb);
        return next++;
      },
      cancel: (h: number) => {
        queue.delete(h);
      },
    },
    pending: () => queue.size,
    frame(now: number) {
      const cbs = [...queue.values()];
      queue.clear();
      for (const cb of cbs) cb(now);
    },
  };
}

describe('GlowDriver', () => {
  const red: GlowSample = { color: [1, 0, 0], intensity: 0.5 };

  it('writes on attach, then only what changed', () => {
    const s = fakeScheduler();
    const d = new GlowDriver(s.scheduler);
    const { target, writes } = fakeTarget();
    let sample = red;
    d.attach(target, () => sample, 0);
    expect(writes).toHaveLength(4);
    s.frame(16);
    expect(writes).toHaveLength(4); // frozen engine: no DOM writes (VD-4)
    sample = { color: [1, 0, 0], intensity: 0.75 };
    s.frame(32);
    expect(writes.slice(4)).toEqual([['--glow-i', '0.750']]);
  });

  it('toggles stale / hdr attributes only on change', () => {
    const s = fakeScheduler();
    const d = new GlowDriver(s.scheduler);
    const { target, attrs } = fakeTarget();
    let sample: GlowSample = red;
    d.attach(target, () => sample);
    expect(attrs.get('data-glow-stale')).toBe(false);
    sample = { color: [2, 0, 0], intensity: 0.5, stale: true };
    s.frame(16);
    expect(attrs.get('data-glow-stale')).toBe(true);
    expect(attrs.get('data-glow-hdr')).toBe(true);
  });

  it('runs one loop for all targets and stops when the last unbinds', () => {
    const s = fakeScheduler();
    const d = new GlowDriver(s.scheduler);
    const un1 = d.attach(fakeTarget().target, () => red);
    const un2 = d.attach(fakeTarget().target, () => red);
    expect(d.size).toBe(2);
    expect(s.pending()).toBe(1);
    un1();
    expect(d.running).toBe(true);
    un2();
    expect(d.running).toBe(false);
    expect(s.pending()).toBe(0);
  });
});
