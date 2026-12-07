/**
 * Local geometry prediction (07 §9.4): turns a predicted prop/assembly
 * transform into per-emitter world matrices for the viewport (relative to the
 * emitter's transform at fetch time), tracks which emitters are predicted,
 * and clears them when the engine's `geom_version` after the gesture has been
 * fetched (debug builds log a mismatch > 1 mm). Topology edits are never
 * predicted: the affected emitters shimmer ("recompiling") until the next
 * `stage.layout`.
 *
 * Owner: stage agent.
 */

import { type StageDoc, type Transform3 } from '@/model';

export interface EmitterPrediction {
  readonly emitter: number;
  readonly mat4: Float32Array;
}

export function predictEmitters(
  _doc: StageDoc,
  _emitterIndexOfProp: ReadonlyMap<string, number>,
  _props: readonly string[],
  _transforms: readonly Transform3[],
): readonly EmitterPrediction[] {
  throw new Error('owner: stage agent');
}

/** World matrix of a prop (assembly chain applied), column-major. */
export function worldMatrix(_doc: StageDoc, _prop: string): Float32Array {
  throw new Error('owner: stage agent');
}
