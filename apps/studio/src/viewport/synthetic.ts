/**
 * Synthetic stage + stream for the perf harness and visual goldens
 * (docs/dev/M1c-frontend.md §7): a deterministic 1 M-pixel layout (e.g. a
 * 1000 × 1000 matrix wall plus props) encoded as an LXPG blob, and a moving
 * gradient/plasma encoded as LXB1 `pixels` frames (raw, lz4, delta_lz4) at a
 * chosen rate and decimation, so Playwright can drive the real decode →
 * viewport path without an engine. Shared by the mock engine
 * (`tests/mock-engine`) and the `/__perf/stage` harness route.
 *
 * Owner: stage agent.
 */

export interface SyntheticStageOptions {
  readonly pixels: number;
  readonly props: number;
  readonly seed: number;
}

export interface SyntheticStage {
  readonly lxpg: ArrayBuffer;
  readonly len: number;
  readonly topo: bigint;
  readonly geom: bigint;
}

export function syntheticStage(_opts: SyntheticStageOptions): SyntheticStage {
  throw new Error('owner: stage agent');
}

/** RGB8 colours of frame `n` of the synthetic pattern for `len / decimate` pixels (deterministic). */
export function syntheticColours(_len: number, _decimate: number, _frame: number, _out: Uint8Array): void {
  throw new Error('owner: stage agent');
}
