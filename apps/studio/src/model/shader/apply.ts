/**
 * Applying an edit (07 §8.11, 02 §10.4): one `set_shader_source` envelope per
 * apply, so each apply is exactly one undo entry; `params` omitted so the
 * engine reconciles (keep same-name compatible values, prune removed, default
 * new). Auto-apply fires 600 ms after typing pauses when the latest reflect
 * of exactly that text has no errors; Apply (Ctrl+Enter / Ctrl+S) does the
 * same immediately. A source equal to the applied one is never sent.
 *
 * Owner: editor agent.
 */

import { type EntityId } from '../json';
import { type GraphOp } from '../graph/commands';

/** Pause before a live apply (07 §8.11). */
export const AUTO_APPLY_MS = 600;

/** The graph op of one apply. */
export function setShaderSourceOp(graph: EntityId, node: EntityId, source: string): GraphOp {
  void graph;
  void node;
  void source;
  throw new Error('owner: editor agent');
}

/** The graph op creating a shader node from a template (`add_shader_node`; the engine computes the type). */
export function addShaderNodeOp(
  graph: EntityId,
  id: EntityId,
  source: string,
  pos: readonly [number, number],
  label: string | null,
): GraphOp {
  void graph;
  void id;
  void source;
  void pos;
  void label;
  throw new Error('owner: editor agent');
}

/** Why Apply is unavailable for `draft`, or null when it can be applied. */
export function applyBlocker(args: {
  readonly draft: string;
  readonly applied: string;
  readonly reflectedSource: string | null;
  readonly reflectHasErrors: boolean;
  readonly readOnlyReason: string | null;
}): string | null {
  void args;
  throw new Error('owner: editor agent');
}
