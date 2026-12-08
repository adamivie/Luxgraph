import { snap, stepDecimals, type ValueRange } from './valueRange';

/**
 * Typed numeric entry with units for `ValueField` (07 §7.3): parsing what the
 * operator types and formatting the value. Pure.
 */

/** Alternative units the operator may type, as `[typed unit] → factor to the field's unit`. */
const CONVERSIONS: Readonly<Record<string, Readonly<Record<string, number>>>> = {
  ms: { s: 1000, ms: 1 },
  s: { ms: 0.001, s: 1, min: 60 },
  hz: { hz: 1, khz: 1000 },
  khz: { hz: 0.001, khz: 1 },
  '%': { '%': 1 },
  db: { db: 1 },
  '°': { '°': 1, deg: 1 },
  px: { px: 1 },
  bpm: { bpm: 1 },
};

export interface ParseOptions {
  readonly unit?: string | undefined;
  readonly range: ValueRange;
}

/**
 * Parses typed input such as `72`, `72 %`, `1.5s` (into a `ms` field), `-3,5`
 * (decimal comma). Returns `null` when the text is not a number (the field
 * shakes and reverts); out-of-range numbers are clamped and snapped.
 */
export function parseValueInput(text: string, { unit, range }: ParseOptions): number | null {
  const m = /^\s*([-+]?(?:\d+[.,]?\d*|[.,]\d+)(?:e[-+]?\d+)?)\s*([^\d\s].*?)?\s*$/i.exec(text);
  if (!m) return null;
  const n = Number((m[1] ?? '').replace(',', '.'));
  if (!Number.isFinite(n)) return null;
  const typed = (m[2] ?? '').trim().toLowerCase();
  let factor = 1;
  if (typed !== '') {
    const field = (unit ?? '').trim().toLowerCase();
    const table = CONVERSIONS[field];
    const f = table?.[typed] ?? (typed === field ? 1 : undefined);
    if (f === undefined) return null;
    factor = f;
  }
  return snap(n * factor, range);
}

/** Decimals shown for a field: explicit, else from the step (continuous fields show 2). */
export function displayDecimals(range: ValueRange, decimals?: number): number {
  if (decimals !== undefined) return decimals;
  return range.step > 0 ? stepDecimals(range.step) : 2;
}

export function formatValue(value: number, decimals: number): string {
  return new Intl.NumberFormat('en-US', {
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
    useGrouping: false,
  }).format(value);
}
