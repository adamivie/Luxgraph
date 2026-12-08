/**
 * Editor state kept per shader node across inspector switches and reloads
 * (07 §4.9): the unapplied draft (with the applied source it was based on,
 * so a draft over a source that changed elsewhere is offered, not silently
 * applied), selection, scroll position, folds, the auto-apply toggle and
 * whether the problems list is open. Stored in prefs under
 * `shaderEditor:<projectKey>:<graph>:<node>`; parsed defensively.
 *
 * Owner: editor agent.
 */

/** Persisted state of one node's editor. */
export interface ShaderEditorMemo {
  /** Unapplied text, if any. */
  readonly draft: string | null;
  /** The applied source the draft started from. */
  readonly base: string | null;
  readonly anchor: number;
  readonly head: number;
  readonly scrollTop: number;
  /** Folded ranges `[from, to]`. */
  readonly folds: readonly (readonly [number, number])[];
  /** Live apply on pause (600 ms, 07 §8.11); default on. */
  readonly autoApply: boolean;
  readonly problemsOpen: boolean;
}

export const DEFAULT_MEMO: ShaderEditorMemo = {
  draft: null,
  base: null,
  anchor: 0,
  head: 0,
  scrollTop: 0,
  folds: [],
  autoApply: true,
  problemsOpen: false,
};

/** Pref key of one node's memo. */
export function memoKey(projectKey: string, graph: string, node: string): string {
  return `shaderEditor:${projectKey}:${graph}:${node}`;
}

/** Parses a stored memo (untrusted), or null. */
export function parseMemo(v: unknown): ShaderEditorMemo | null {
  void v;
  throw new Error('owner: editor agent');
}
