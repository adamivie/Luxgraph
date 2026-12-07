import { linearToRgb, parseColor, type Rgb, rgbToLinear, rgbToOklch, oklchToRgb, to255 } from '../color';
import { tokens } from '../tokens';

/**
 * Glow math (07 §7.4): engine colours → the four custom properties the CSS
 * glow recipe reads, plus the synthetic pulse shapes allowed for states that
 * have no continuous engine signal. Pure; the per-frame writer is `GlowDriver`.
 */

/** Custom properties read by the glow recipes (`recipes.css.ts`). */
export const GLOW_PROPS = {
  /** Red channel, 0–255, sRGB after tonemap and L floor. */
  r: '--glow-r',
  /** Green channel, 0–255. (07 §7.4 writes `--glow-r/g/b` for colour and `--glow-g` for intensity; intensity is `--glow-i` here so the names do not collide.) */
  g: '--glow-g',
  /** Blue channel, 0–255. */
  b: '--glow-b',
  /** Intensity `g` ∈ [0, 1]. */
  i: '--glow-i',
} as const;

/** Data attributes the driver toggles (state is never shown by glow alone, §22.1). */
export const GLOW_ATTRS = {
  /** Data stale (disconnected / stream stalled): glow drops to idle, hatched overlay (§7.4). */
  stale: 'data-glow-stale',
  /** Content too dark to glow: hollow chip with a `border.hi` ring (§7.3). */
  hollow: 'data-glow-hollow',
  /** Some linear channel > 1: "+" corner mark (§7.3). */
  hdr: 'data-glow-hdr',
} as const;

export interface GlowState {
  /** sRGB 0–255 channels of the glow / chip core colour. */
  readonly rgb: readonly [number, number, number];
  /** Intensity in [0, 1] after the HDR boost. */
  readonly intensity: number;
  readonly hollow: boolean;
  readonly hdr: boolean;
  readonly stale: boolean;
}

const clamp01 = (x: number): number => (Number.isFinite(x) ? Math.min(1, Math.max(0, x)) : 0);

/**
 * `c' = c / max(1, max(c))`, sRGB-encoded; the overflow `max(c) − 1` (capped)
 * is returned so it can raise the intensity (07 §7.4).
 */
export function tonemap(linear: Rgb): { readonly rgb: Rgb; readonly overflow: number; readonly hdr: boolean } {
  const safe: Rgb = [Math.max(0, linear[0] || 0), Math.max(0, linear[1] || 0), Math.max(0, linear[2] || 0)];
  const m = Math.max(safe[0], safe[1], safe[2]);
  const scale = 1 / Math.max(1, m);
  return {
    rgb: linearToRgb([safe[0] * scale, safe[1] * scale, safe[2] * scale]),
    overflow: Math.min(tokens.glow.hdr.overflowCap, Math.max(0, m - 1)),
    hdr: m > 1,
  };
}

/**
 * Glow state for a linear (engine) colour at intensity `g`: tonemap, HDR boost,
 * OKLCh L floor at `glow.minCoreL`, hollow detection for near-black content.
 */
export function glowFromLinear(linear: Rgb, intensity: number, stale = false): GlowState {
  const { rgb, overflow, hdr } = tonemap(linear);
  const lch = rgbToOklch(rgb);
  const hollow = lch.l < tokens.glow.hollowMaxL;
  const core = lch.l < tokens.glow.minCoreL ? oklchToRgb({ ...lch, l: tokens.glow.minCoreL }) : rgb;
  const boost = (tokens.glow.hdr.boostMax * overflow) / tokens.glow.hdr.overflowCap;
  const g = stale ? Math.min(clamp01(intensity), tokens.glow.level.idle) : clamp01(clamp01(intensity) + boost);
  return { rgb: to255(core), intensity: g, hollow, hdr, stale };
}

/** Glow state for a Document colour (sRGB hex / rgb() string) at intensity `g`. */
export function glowFromCss(color: string, intensity: number, stale = false): GlowState {
  return glowFromLinear(rgbToLinear(parseColor(color).rgb), intensity, stale);
}

/** Intensity is written with 3 decimals: finer steps are invisible and would defeat the change check. */
export function formatIntensity(g: number): string {
  return clamp01(g).toFixed(3);
}

/** The custom properties for a glow state, as `[name, value]` pairs. */
export function glowProperties(state: GlowState): readonly (readonly [string, string])[] {
  return [
    [GLOW_PROPS.r, String(state.rgb[0])],
    [GLOW_PROPS.g, String(state.rgb[1])],
    [GLOW_PROPS.b, String(state.rgb[2])],
    [GLOW_PROPS.i, formatIntensity(state.intensity)],
  ];
}

/** Static glow as an inline-style object (Document colours; React renders it once per prop change). */
export function glowStyle(state: GlowState): Record<string, string> {
  return Object.fromEntries(glowProperties(state));
}

export type PulseKind = 'armed' | 'recording' | 'bta' | 'queued';

export interface PulseInput {
  /** Monotonic time in ms (armed / recording / BTA run on wall time). */
  readonly timeMs: number;
  /** Engine beat position from `beatNow()`; queued pulses are phase-locked to it (§4.8). */
  readonly beat?: number;
  /** Quantize grid in beats; one on/off cycle per grid step. Default 1 beat. */
  readonly gridBeats?: number | undefined;
  /** `prefers-reduced-motion` or the in-app setting: no pulses (§7.5). */
  readonly reducedMotion?: boolean;
}

/**
 * Synthetic pulse intensity for states without a continuous engine signal
 * (07 §7.4 `glow.pulse`). Sines start at their minimum at t = 0; the queued
 * square wave is "on" for the first `duty` of each grid step. With reduced
 * motion the pulse is replaced by a steady level (the maximum), and queued
 * pads switch to their static striped pattern in CSS.
 */
export function pulseIntensity(kind: PulseKind, input: PulseInput): number {
  const p = tokens.glow.pulse;
  switch (kind) {
    case 'armed':
    case 'recording': {
      const spec = p[kind];
      if (input.reducedMotion === true) return spec.max;
      return sine(spec.min, spec.max, (input.timeMs / 1000) * spec.hz);
    }
    case 'bta': {
      if (input.reducedMotion === true) return p.bta.max;
      return sine(p.bta.min, p.bta.max, input.timeMs / p.bta.periodMs);
    }
    case 'queued': {
      if (input.reducedMotion === true) return p.queued.max;
      const grid = input.gridBeats !== undefined && input.gridBeats > 0 ? input.gridBeats : 1;
      const beat = input.beat ?? 0;
      const phase = (((beat / grid) % 1) + 1) % 1;
      return phase < p.queued.duty ? p.queued.max : p.queued.min;
    }
  }
}

function sine(min: number, max: number, cycles: number): number {
  return min + (max - min) * (0.5 - 0.5 * Math.cos(2 * Math.PI * cycles));
}

/**
 * Port/wire activity flash (`glow.pulse.activity`): full for `holdMs` after the
 * last activity, then a linear decay to idle over `decayMs`.
 */
export function activityIntensity(msSinceActivity: number): number {
  const { holdMs, decayMs } = tokens.glow.pulse.activity;
  const idle = tokens.glow.level.idle;
  if (msSinceActivity < 0 || !Number.isFinite(msSinceActivity)) return idle;
  if (msSinceActivity <= holdMs) return 1;
  const t = (msSinceActivity - holdMs) / decayMs;
  return t >= 1 ? idle : 1 - (1 - idle) * t;
}

/**
 * Playing clip slot intensity (§7.4 table): `glow.playing × clamp(mean × 2, 0.3, 1)`.
 */
export function playingIntensity(stripMean: number): number {
  return tokens.glow.level.playing * Math.min(1, Math.max(0.3, (Number.isFinite(stripMean) ? stripMean : 0) * 2));
}
