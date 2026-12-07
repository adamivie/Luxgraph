import { parseColor, type Rgb, rgbToLinear } from '../color';
import { type GlowSource } from '../glow/GlowDriver';
import { type MeterSource } from '../widgets/Meter';

/**
 * Synthetic "engine" for the living design page (07 §7.7): a meter whose level
 * is either set by a slider or follows a deterministic test waveform, plus a
 * beat clock. Plays the role the LiveBus plays in the app, so glows, meters and
 * faders are exercised through the same per-frame paths (`GlowDriver`, canvas
 * meters) with known values (VD-4).
 */
export interface SyntheticEngine {
  /** Manual level 0–1 (used while the waveform is off). */
  readonly setLevel: (level: number) => void;
  readonly level: () => number;
  /** Start/stop the deterministic waveform (frozen = the "engine frozen" case of VD-4). */
  readonly setRunning: (running: boolean) => void;
  readonly running: () => boolean;
  /** Mean/peak reading at a frame time. */
  readonly meter: MeterSource;
  /** Glow for an element showing `color` lit by the meter (`playing` scales like a playing pad). */
  readonly glow: (color: string, scale?: (mean: number) => number) => GlowSource;
  /** Beat position at a frame time (128 BPM while running, frozen otherwise). */
  readonly beatNow: () => number;
}

/** Deterministic test waveform: slow swell plus a faster flutter, in [0.05, 0.95]. */
export function testWaveform(tMs: number): number {
  const t = tMs / 1000;
  const v = 0.5 + 0.32 * Math.sin(2 * Math.PI * t * 0.6) + 0.12 * Math.sin(2 * Math.PI * t * 3.7);
  return Math.min(0.95, Math.max(0.05, v));
}

const BPM = 128;

export function createSyntheticEngine(
  initialLevel = 0.5,
  now: () => number = () => performance.now(),
): SyntheticEngine {
  let level = initialLevel;
  let running = false;
  /** Waveform time accumulates only while running, so pausing freezes it exactly. */
  let waveBase = 0;
  let runningSince: number | null = null;

  const waveTime = (t: number): number => waveBase + (runningSince === null ? 0 : t - runningSince);
  const read = (t: number): { mean: number; peak: number } => {
    if (!running) return { mean: level, peak: level };
    const mean = testWaveform(waveTime(t));
    return { mean, peak: Math.min(1, mean + 0.06) };
  };
  const linearCache = new Map<string, Rgb>();
  const linearOf = (color: string): Rgb => {
    let lin = linearCache.get(color);
    if (lin === undefined) {
      lin = rgbToLinear(parseColor(color).rgb);
      linearCache.set(color, lin);
    }
    return lin;
  };

  return {
    setLevel: (l) => {
      level = Math.min(1, Math.max(0, l));
    },
    level: () => level,
    setRunning: (r) => {
      if (r === running) return;
      const t = now();
      if (r) runningSince = t;
      else {
        waveBase = waveTime(t);
        runningSince = null;
      }
      running = r;
    },
    running: () => running,
    meter: read,
    glow:
      (color, scale = (m) => m) =>
      (t) => ({ color: linearOf(color), intensity: scale(read(t).mean) }),
    beatNow: () => (waveTime(now()) / 60000) * BPM,
  };
}
