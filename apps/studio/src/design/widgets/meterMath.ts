import { tokens } from '../tokens';

/**
 * Meter model (07 §7.3 Meter: segmented glow bar, mean + peak hairline with a
 * 1.5 s hold). Pure; `Meter` draws it.
 */

export interface MeterReading {
  /** Mean level 0–1 (solid bar). */
  readonly mean: number;
  /** Instantaneous peak 0–1 (feeds the held hairline). */
  readonly peak: number;
}

const clamp01 = (x: number): number => (Number.isFinite(x) ? Math.min(1, Math.max(0, x)) : 0);

/**
 * Peak-hold hairline: jumps up immediately, holds for `holdMs`, then falls at
 * `fallPerSec` of full scale per second (never below the current peak input).
 */
export class PeakHold {
  #value = 0;
  #holdUntil = Number.NEGATIVE_INFINITY;
  #last: number | null = null;
  readonly #holdMs: number;
  readonly #fallPerSec: number;

  constructor(holdMs: number = tokens.timing.meterPeakHoldMs, fallPerSec: number = tokens.timing.meterPeakFallPerSec) {
    this.#holdMs = holdMs;
    this.#fallPerSec = fallPerSec;
  }

  get value(): number {
    return this.#value;
  }

  update(peak: number, nowMs: number): number {
    const p = clamp01(peak);
    const dt = this.#last === null ? 0 : Math.max(0, nowMs - this.#last);
    this.#last = nowMs;
    if (p >= this.#value) {
      this.#value = p;
      this.#holdUntil = nowMs + this.#holdMs;
    } else if (nowMs > this.#holdUntil) {
      this.#value = Math.max(p, this.#value - (this.#fallPerSec * dt) / 1000);
    }
    return this.#value;
  }

  reset(): void {
    this.#value = 0;
    this.#holdUntil = Number.NEGATIVE_INFINITY;
    this.#last = null;
  }
}

export interface SegmentLayout {
  /** Number of segments along the meter. */
  readonly count: number;
  /** Segment pitch (segment + gap) in device pixels. */
  readonly pitch: number;
  /** Segment thickness along the axis, device pixels. */
  readonly size: number;
}

/** Segments for a meter of `lengthPx` device pixels at `dpr`. */
export function segmentLayout(lengthPx: number, dpr: number): SegmentLayout {
  const size = Math.max(1, Math.round(tokens.meter.segmentPx * dpr));
  const pitch = size + Math.max(1, Math.round(tokens.meter.gapPx * dpr));
  return { count: Math.max(1, Math.floor((lengthPx + (pitch - size)) / pitch)), pitch, size };
}

/** Segments lit for a level: a segment lights once the level reaches its centre. */
export function litSegments(level: number, count: number): number {
  return Math.min(count, Math.round(clamp01(level) * count));
}
