import { tokens } from '../tokens';

/**
 * Value math shared by the continuous controls (Knob, Fader, ValueField):
 * clamping, step snapping without float drift, keyboard/drag/wheel deltas
 * (07 §22.1 ARIA sliders, §4.7 gestures). Pure; the DOM wiring lives in
 * `useSliderInput`.
 */

export interface ValueRange {
  readonly min: number;
  readonly max: number;
  /** Snap increment; 0 means continuous (keyboard then moves 1 % of the range). */
  readonly step: number;
}

export function clamp(value: number, min: number, max: number): number {
  if (Number.isNaN(value)) return min;
  return value < min ? min : value > max ? max : value;
}

/** Number of decimals in a step (`0.05` → 2), so snapped values print without float noise. */
export function stepDecimals(step: number): number {
  if (!Number.isFinite(step) || step <= 0 || Number.isInteger(step)) return 0;
  const text = String(step);
  const exp = /e-(\d+)$/.exec(text);
  if (exp) return Number(exp[1]);
  return text.split('.')[1]?.length ?? 0;
}

/** Clamps to the range and snaps to `min + k·step`. */
export function snap(value: number, range: ValueRange): number {
  const v = clamp(value, range.min, range.max);
  if (range.step <= 0) return v;
  const k = Math.round((v - range.min) / range.step);
  const snapped = range.min + k * range.step;
  const decimals = Math.max(stepDecimals(range.step), stepDecimals(range.min));
  return clamp(Number(snapped.toFixed(decimals)), range.min, range.max);
}

export function toNorm(value: number, range: ValueRange): number {
  const span = range.max - range.min;
  return span === 0 ? 0 : clamp((value - range.min) / span, 0, 1);
}

export function fromNorm(norm: number, range: ValueRange): number {
  return range.min + clamp(norm, 0, 1) * (range.max - range.min);
}

/** The keyboard/wheel increment: the step, or 1 % of the range for continuous controls. */
export function baseIncrement(range: ValueRange): number {
  return range.step > 0 ? range.step : (range.max - range.min) / 100;
}

/**
 * Fine increment (Shift): a tenth of the base increment for continuous values;
 * discrete ranges cannot go finer than their step.
 */
export function fineIncrement(range: ValueRange): number {
  return range.step > 0 ? range.step : baseIncrement(range) * tokens.interaction.fineFactor;
}

export interface KeyInput {
  readonly key: string;
  readonly shiftKey: boolean;
}

/**
 * Value after a key press, or `null` when the key is not a slider key
 * (WAI-ARIA slider pattern: arrows ± step, PageUp/PageDown ± 10 steps,
 * Home/End to the bounds; Shift is the fine modifier).
 */
export function keyboardValue(input: KeyInput, value: number, range: ValueRange): number | null {
  const inc = input.shiftKey ? fineIncrement(range) : baseIncrement(range);
  const coarse = baseIncrement(range) * tokens.interaction.coarseFactor;
  switch (input.key) {
    case 'ArrowUp':
    case 'ArrowRight':
      return snap(value + inc, range);
    case 'ArrowDown':
    case 'ArrowLeft':
      return snap(value - inc, range);
    case 'PageUp':
      return snap(value + coarse, range);
    case 'PageDown':
      return snap(value - coarse, range);
    case 'Home':
      return range.min;
    case 'End':
      return range.max;
    default:
      return null;
  }
}

/**
 * Relative drag: `deltaPx` along the control's axis (positive = increase)
 * over `pxPerRange` for the full range; the fine modifier scales it down.
 */
export function dragValue(
  startValue: number,
  deltaPx: number,
  range: ValueRange,
  pxPerRange: number,
  fine: boolean,
): number {
  const factor = fine ? tokens.interaction.fineFactor : 1;
  const span = range.max - range.min;
  return snap(startValue + (deltaPx / pxPerRange) * span * factor, range);
}

/** One increment per wheel notch, toward the scroll direction (wheel up = increase). */
export function wheelValue(value: number, deltaY: number, range: ValueRange, fine: boolean): number {
  if (deltaY === 0) return value;
  const inc = fine ? fineIncrement(range) : baseIncrement(range);
  return snap(value + (deltaY < 0 ? inc : -inc), range);
}
