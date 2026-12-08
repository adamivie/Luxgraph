/**
 * Graph edits through `EngineSync` (07 §4.5): one envelope per gesture,
 * predictions for `move_nodes`, `set_param`, `set_bypass` and labels, ghosts
 * (`GhostSpec` create/remove at the node/edge pointer) for structural ops,
 * and gestures (`gesture.begin` → `cmd.apply {group}`… → `gesture.end`) for
 * multi-envelope interactions so each is still one undo entry. Edits on an
 * inline subgraph target go through `editAt` (one `set_subgraph`) and show a
 * spinner ghost on the host until confirmed.
 *
 * Every function resolves `true` when the engine applied the edit; failures
 * are reported (toast + inline error), and the prediction is dropped so the
 * view returns to the mirror (07 §4.1 principle 4).
 *
 * Owner: canvas agent.
 */

import { type GraphDoc, type GraphTarget, type LocalEdit } from '@/model';
import { type ShellServices } from '@/shell';

export interface GraphEditOptions {
  /** Swallow the failure toast (callers that report themselves). */
  readonly quiet?: boolean;
}

/** Sends `edits` on `target` as one undoable envelope labelled `label`. */
export function applyGraphEdits(
  _services: ShellServices,
  _target: GraphTarget,
  _outer: GraphDoc,
  _edits: readonly LocalEdit[],
  _label: string,
  _opts?: GraphEditOptions,
): Promise<boolean> {
  throw new Error('owner: canvas agent');
}

/** An open edit gesture: grouped envelopes, one undo entry on `end(true)`. */
export interface GraphGesture {
  readonly send: (edits: readonly LocalEdit[]) => Promise<boolean>;
  readonly end: (commit: boolean) => Promise<void>;
}

export function beginGraphGesture(
  _services: ShellServices,
  _target: GraphTarget,
  _outer: () => GraphDoc,
  _label: string,
): Promise<GraphGesture | null> {
  throw new Error('owner: canvas agent');
}
