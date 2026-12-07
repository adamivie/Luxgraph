/**
 * `PreviewQualityController` (07 §5.5, §10.3): picks the `pixels` stream
 * parameters (rate, decimate, format, encoding, ranges) from the pixel count,
 * the visible/dense estimate, the link, the GPU tier, visibility and power,
 * with 2 s hysteresis and never during a pointer gesture; and steps the
 * viewport down/up on measured frame time (bloom ½ → ¼, point budget halves,
 * rate 30 → 15; back up after 10 s of headroom).
 *
 * Owner: stage agent.
 */

import { type PixelEncoding, type PixelFormat } from '@/gen/proto';

export type GpuTier = 0 | 1 | 2 | 3;
export type LinkClass = 'local' | 'lan' | 'wan';

export interface QualityInputs {
  readonly pixels: number;
  /** Frustum-culled estimate of pixels on screen. */
  readonly visible: number;
  /** Pixels per screen pixel in the densest region. */
  readonly density: number;
  readonly link: LinkClass;
  readonly tier: GpuTier;
  readonly hidden: boolean;
  readonly battery: boolean;
  readonly gesture: boolean;
  /** Emitter ranges covering ≥ 80 % of the view when zoomed in (≤ 20 % of emitters), else null. */
  readonly focusRanges: readonly (readonly [number, number])[] | null;
  readonly nowMs: number;
}

export interface StreamChoice {
  /** 0 = close the stream (hidden window). */
  readonly rateHz: 0 | 15 | 30 | 60;
  readonly decimate: number;
  readonly format: PixelFormat;
  readonly encoding: PixelEncoding;
  /** Up to 4 merged `[first, end)` ranges at d = 1, or null for the whole table. */
  readonly ranges: readonly (readonly [number, number])[] | null;
}

export const POINT_BUDGET: Readonly<Record<GpuTier, number>> = { 0: 100_000, 1: 300_000, 2: 1_000_000, 3: 2_000_000 };
export const HYSTERESIS_MS = 2000;

export class PreviewQualityController {
  constructor(_initial: QualityInputs) {
    throw new Error('owner: stage agent');
  }

  /** The current choice; changes at most every {@link HYSTERESIS_MS}, never during a gesture. */
  readonly update = (_inputs: QualityInputs): StreamChoice => {
    throw new Error('owner: stage agent');
  };

  /** Feeds the viewport's measured frame time (step-down after 2 s over budget, up after 10 s of headroom). */
  readonly reportFrame = (_gpuMs: number | null, _cpuMs: number, _nowMs: number): void => {
    throw new Error('owner: stage agent');
  };
}

/** 300 ms micro-benchmark (250 k instanced bulbs offscreen) → tier (07 §23.3). */
export function measureGpuTier(): Promise<GpuTier> {
  throw new Error('owner: stage agent');
}
