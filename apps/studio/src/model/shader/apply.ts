/**
 * Applying an edit (07 §8.11, 02 §10.4): one `set_shader_source` envelope per
 * apply, so each apply is exactly one undo entry; `params` omitted so the
 * engine reconciles (keep same-name compatible values, prune removed, default
 * new). Auto-apply fires 600 ms after typing pauses when the latest reflect
 * of exactly that text has no errors; Apply (Ctrl+Enter / Ctrl+S) does the
 * same immediately. A source equal to the applied one is never sent.
 */

import { type EntityId } from '../json';
import { type GraphOp } from '../graph/commands';

/** Pause before a live apply (07 §8.11). */
export const AUTO_APPLY_MS = 600;

/** Undo label of one apply. */
export const APPLY_LABEL = 'Edit shader';

/** Why Apply is unavailable, as shown on the disabled button. */
export const APPLY_BLOCKERS = {
  unchanged: 'Nothing to apply: the editor shows the running source.',
  reflecting: 'Checking the source…',
  errors: 'Fix the errors first: a source with errors is never sent (the last applied version keeps running).',
} as const;

/** The graph op of one apply. */
export function setShaderSourceOp(graph: EntityId, node: EntityId, source: string): GraphOp {
  return { op: 'set_shader_source', graph, node, source };
}

/** The graph op creating a shader node from a template (`add_shader_node`; the engine computes the type). */
export function addShaderNodeOp(
  graph: EntityId,
  id: EntityId,
  source: string,
  pos: readonly [number, number],
  label: string | null,
): GraphOp {
  return {
    op: 'add_shader_node',
    graph,
    id,
    source,
    pos: [pos[0], pos[1]],
    ...(label === null || label === '' ? {} : { label }),
  };
}

/** Why Apply is unavailable for `draft`, or null when it can be applied. */
export function applyBlocker(args: {
  readonly draft: string;
  readonly applied: string;
  readonly reflectedSource: string | null;
  readonly reflectHasErrors: boolean;
  readonly readOnlyReason: string | null;
}): string | null {
  if (args.readOnlyReason !== null) return args.readOnlyReason;
  if (args.draft === args.applied) return APPLY_BLOCKERS.unchanged;
  if (args.reflectedSource !== args.draft) return APPLY_BLOCKERS.reflecting;
  if (args.reflectHasErrors) return APPLY_BLOCKERS.errors;
  return null;
}
