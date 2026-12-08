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
import { invert, multiply } from '@/viewport';

import { trsMatrix } from './xform';

export interface EmitterPrediction {
  readonly emitter: number;
  readonly mat4: Float32Array;
}

const IDENTITY = new Float32Array([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);

/** World matrix of an assembly (its parent chain applied; cycles stop the chain). */
function assemblyMatrix(doc: StageDoc, id: string | null, seen = new Set<string>()): Float32Array {
  if (id === null || seen.has(id)) return IDENTITY;
  const a = doc.assemblies[id];
  if (a === undefined) return IDENTITY;
  seen.add(id);
  return multiply(assemblyMatrix(doc, a.parent, seen), trsMatrix(a.transform));
}

/** World matrix of a prop with an explicit local transform. */
export function worldMatrixWith(doc: StageDoc, prop: string, local: Transform3): Float32Array {
  return multiply(assemblyMatrix(doc, doc.props[prop]?.parent ?? null), trsMatrix(local));
}

/**
 * Per-emitter matrices that move the pixels of the last geometry (built from
 * the document transforms) to where the predicted transforms put them:
 * `W_new · W_old⁻¹`, uploaded as emitter transforms during a drag.
 */
export function predictEmitters(
  doc: StageDoc,
  emitterIndexOfProp: ReadonlyMap<string, number>,
  props: readonly string[],
  transforms: readonly Transform3[],
): readonly EmitterPrediction[] {
  const out: EmitterPrediction[] = [];
  props.forEach((id, i) => {
    const t = transforms[i];
    const emitter = emitterIndexOfProp.get(id);
    const p = doc.props[id];
    if (t === undefined || emitter === undefined || p === undefined) return;
    out.push({ emitter, mat4: multiply(worldMatrixWith(doc, id, t), invert(worldMatrix(doc, id))) });
  });
  return out;
}

/** World matrix of a prop (assembly chain applied), column-major. */
export function worldMatrix(doc: StageDoc, prop: string): Float32Array {
  const p = doc.props[prop];
  if (p === undefined) return IDENTITY;
  return worldMatrixWith(doc, prop, p.transform);
}
