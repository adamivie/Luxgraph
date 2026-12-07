import { type RefObject, useMemo } from 'react';

import { type Rgb, parseColor, rgbToLinear } from '../color';
import { useReducedMotion } from '../fx';
import { type PulseKind, pulseIntensity } from './glow';
import { type GlowSource, type GlowTarget } from './GlowDriver';
import { useGlow } from './useGlow';

export interface PulseOptions {
  /** Engine beat position (`EngineClock.beatNow()`, 07 §4.8); queued pulses lock to it. */
  readonly beatNow?: (() => number) | undefined;
  /** Quantize grid in beats (queued pulse period). */
  readonly gridBeats?: number | undefined;
}

/**
 * Synthetic pulse glow for states with no continuous engine signal — armed,
 * recording, queued, BTA (07 §7.4) — on a glow host element. `kind = null`
 * leaves the element's static glow alone. Reduced motion turns the pulse into
 * a steady level (07 §7.5).
 */
export function usePulseGlow(
  ref: RefObject<(Element & GlowTarget) | null>,
  kind: PulseKind | null,
  color: string,
  options: PulseOptions = {},
): void {
  const reduced = useReducedMotion();
  const linear: Rgb = useMemo(() => rgbToLinear(parseColor(color).rgb), [color]);
  const { beatNow, gridBeats } = options;
  const source: GlowSource | null =
    kind === null
      ? null
      : (now) => ({
          color: linear,
          intensity: pulseIntensity(kind, {
            timeMs: now,
            beat: beatNow?.() ?? now / 500,
            gridBeats,
            reducedMotion: reduced,
          }),
        });
  useGlow(ref, source);
}
