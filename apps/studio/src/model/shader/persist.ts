/**
 * Editor state kept per shader node across inspector switches and reloads
 * (07 §4.9): the unapplied draft (with the applied source it was based on,
 * so a draft over a source that changed elsewhere is offered, not silently
 * applied), selection, scroll position, folds, the auto-apply toggle and
 * whether the problems list is open. Stored in prefs under
 * `shaderEditor:<projectKey>:<graph>:<node>`; parsed defensively.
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

/** Throttle of memo writes while typing / scrolling. */
export const MEMO_WRITE_MS = 500;

/** Pref key prefix of the memos. */
export const MEMO_PREFIX = 'shaderEditor:';

/** Pref key of one node's memo. */
export function memoKey(projectKey: string, graph: string, node: string): string {
  return `${MEMO_PREFIX}${projectKey}:${graph}:${node}`;
}

/** Pref key prefix of every memo of one project (stale memos of removed nodes are pruned by it). */
export function memoProjectPrefix(projectKey: string): string {
  return `${MEMO_PREFIX}${projectKey}:`;
}

/** The `graph` and `node` of a memo key of `projectKey`, or null. */
export function memoKeyParts(
  key: string,
  projectKey: string,
): { readonly graph: string; readonly node: string } | null {
  const prefix = memoProjectPrefix(projectKey);
  if (!key.startsWith(prefix)) return null;
  const rest = key.slice(prefix.length);
  const sep = rest.indexOf(':');
  if (sep <= 0 || sep === rest.length - 1) return null;
  return { graph: rest.slice(0, sep), node: rest.slice(sep + 1) };
}

function offset(v: unknown): number {
  return typeof v === 'number' && Number.isFinite(v) && v >= 0 ? Math.trunc(v) : 0;
}

function textOrNull(v: unknown): string | null {
  return typeof v === 'string' ? v : null;
}

function folds(v: unknown): (readonly [number, number])[] {
  if (!Array.isArray(v)) return [];
  const out: (readonly [number, number])[] = [];
  for (const f of v as unknown[]) {
    if (!Array.isArray(f) || f.length !== 2) continue;
    const a: unknown = f[0];
    const b: unknown = f[1];
    if (typeof a === 'number' && typeof b === 'number' && Number.isInteger(a) && Number.isInteger(b) && 0 <= a && a < b)
      out.push([a, b]);
  }
  return out;
}

/** Parses a stored memo (untrusted), or null. Missing fields take their defaults (older memos). */
export function parseMemo(v: unknown): ShaderEditorMemo | null {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return null;
  const r = v as Readonly<Record<string, unknown>>;
  const draft = textOrNull(r['draft']);
  return {
    draft,
    // A draft without a base cannot be compared with the running source: it is offered, never applied blindly.
    base: draft === null ? null : textOrNull(r['base']),
    anchor: offset(r['anchor']),
    head: offset(r['head']),
    scrollTop: offset(r['scrollTop']),
    folds: folds(r['folds']),
    autoApply: typeof r['autoApply'] === 'boolean' ? r['autoApply'] : DEFAULT_MEMO.autoApply,
    problemsOpen: typeof r['problemsOpen'] === 'boolean' ? r['problemsOpen'] : DEFAULT_MEMO.problemsOpen,
  };
}

/** True when the memo carries nothing beyond the defaults (it is removed instead of stored). */
export function isDefaultMemo(m: ShaderEditorMemo): boolean {
  return (
    m.draft === null &&
    m.anchor === 0 &&
    m.head === 0 &&
    m.scrollTop === 0 &&
    m.folds.length === 0 &&
    m.autoApply === DEFAULT_MEMO.autoApply &&
    m.problemsOpen === DEFAULT_MEMO.problemsOpen
  );
}
