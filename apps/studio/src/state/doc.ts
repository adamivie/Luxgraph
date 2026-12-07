/**
 * Document mirror + pending overlay (07 §4.3–§4.5), as pure functions over an
 * immutable {@link DocState}; the store slice (`docSlice.ts`) commits their
 * results in one `set()` each.
 *
 * `view = mirror ⊕ pending` is always recomputed from scratch, so dropping
 * pending ops always yields exactly the server state (07 §4.1 principle 4), and
 * with no predicting op pending `view === mirror` (UI-P2).
 */

import { type Draft, freeze, produce } from 'immer';

import { type ClientId, type DocPatchMsg, type DocPath, type DocRev, type LuxRpcError } from '@/net';

import { applyPatch, PatchError } from './patch';

/** The canonical document JSON (01 §10.5): one tree rooted at `/`. */
export type CanonicalDoc = Readonly<Record<string, unknown>>;

/** What to draw for a structural op until it is confirmed (07 §4.5). */
export type GhostSpec =
  /** A dashed outline of something being created at `path` (value = what it will look like). */
  | { readonly kind: 'create'; readonly path: DocPath; readonly value?: unknown }
  /** Something being removed: faded 40 % with strike-through. */
  | { readonly kind: 'remove'; readonly path: DocPath }
  /** A server-derived result: spinner on the invoking control. */
  | { readonly kind: 'spinner'; readonly path: DocPath };

export interface PendingOp {
  /** Envelope seq (01 §6.3), matched against `doc.patch.origin.seq` (07 R1). */
  readonly seq: number;
  readonly sentAt: number;
  readonly label: string;
  /** Local prediction, only for whitelisted ops (07 §4.5). */
  readonly predict?: (draft: Draft<CanonicalDoc>) => void;
  readonly ghost?: GhostSpec;
  /** `sent` until confirmed; `overdue` (amber) after max(2 s, 10 × RTT) without confirmation. */
  readonly status: 'sent' | 'overdue';
  /** Rev of the `cmd.apply` result once known: the op is confirmed when the mirror reaches it. */
  readonly appliedRev: DocRev | null;
}

/** A rejected or lost edit, for the inline error at its control and a toast (07 §4.5). */
export interface EditError {
  readonly seq: number;
  readonly label: string;
  readonly error: LuxRpcError;
  readonly at: number;
}

export interface DocState {
  /** Rev of the mirror; null before the first snapshot. */
  readonly rev: DocRev | null;
  readonly mirror: CanonicalDoc;
  readonly pending: readonly PendingOp[];
  readonly view: CanonicalDoc;
  /** Most recent edit failures (newest last, bounded). */
  readonly errors: readonly EditError[];
}

export const MAX_EDIT_ERRORS = 20;

const EMPTY_DOC: CanonicalDoc = freeze({}, true);

export const initialDocState: DocState = {
  rev: null,
  mirror: EMPTY_DOC,
  pending: [],
  view: EMPTY_DOC,
  errors: [],
};

/** Recomputes `view` from `mirror` and the predicting pending ops. */
export function computeView(mirror: CanonicalDoc, pending: readonly PendingOp[]): CanonicalDoc {
  if (!pending.some((p) => p.predict !== undefined)) return mirror;
  return produce(mirror, (draft) => {
    for (const op of pending) {
      if (op.predict === undefined) continue;
      try {
        op.predict(draft);
      } catch (err) {
        // A prediction that no longer applies (its target was removed) is skipped; the
        // confirming patch or the rejection settles the op.
        console.warn(`prediction for "${op.label}" (seq ${op.seq}) failed`, err);
      }
    }
  });
}

export function resetFromSnapshot(s: DocState, rev: DocRev, doc: unknown): DocState {
  const mirror: CanonicalDoc = freeze(
    typeof doc === 'object' && doc !== null && !Array.isArray(doc) ? (doc as CanonicalDoc) : {},
    true,
  );
  // Ops the snapshot already contains are confirmed.
  const pending = s.pending.filter((p) => p.appliedRev === null || p.appliedRev > rev);
  return { ...s, rev, mirror, pending, view: computeView(mirror, pending) };
}

export type PatchOutcome =
  /** All messages applied (or skipped as already contained). */
  | { readonly kind: 'ok'; readonly applied: number }
  /** `base_rev` ≠ local rev: the mirror kept everything before the gap; resnapshot. */
  | { readonly kind: 'gap'; readonly applied: number; readonly expected: DocRev | null; readonly got: DocRev }
  /** An op could not be applied (the engine and mirror disagree): resnapshot. */
  | { readonly kind: 'error'; readonly applied: number; readonly error: PatchError };

export interface ApplyOptions {
  /** This client's id (from hello), to match confirmations. */
  readonly me: ClientId | null;
  /**
   * Accept rev jumps of patches marked `filtered` (filtered subscriptions,
   * 01 §10.5). The main window subscribes unfiltered and leaves this off.
   */
  readonly acceptFilteredJumps: boolean;
}

/**
 * Applies a batch of `doc.patch` messages in order (07 §4.4: the batch of one
 * animation frame → one commit). Messages at or below the current rev are
 * skipped (resume replay / snapshot overlap).
 */
export function applyPatchMessages(
  s: DocState,
  msgs: readonly DocPatchMsg[],
  opts: ApplyOptions,
): { readonly state: DocState; readonly outcome: PatchOutcome } {
  if (s.rev === null) {
    // No snapshot yet: nothing to apply against. The client buffers patches during sync, so
    // this only happens for stray patches; the caller resyncs.
    const got = msgs[0]?.base_rev ?? 0;
    return msgs.length === 0
      ? { state: s, outcome: { kind: 'ok', applied: 0 } }
      : { state: s, outcome: { kind: 'gap', applied: 0, expected: null, got } };
  }
  let rev: DocRev = s.rev;
  let mirror = s.mirror;
  let pending = s.pending;
  let applied = 0;
  let outcome: PatchOutcome | null = null;
  for (const m of msgs) {
    if (m.rev <= rev) continue;
    const contiguous = m.base_rev === rev;
    const filteredJump = opts.acceptFilteredJumps && m.filtered === true && m.base_rev > rev;
    if (!contiguous && !filteredJump) {
      outcome = { kind: 'gap', applied, expected: rev, got: m.base_rev };
      break;
    }
    try {
      mirror = applyPatch(mirror, m.ops);
    } catch (err) {
      const error = err instanceof PatchError ? err : new PatchError(-1, String(err));
      outcome = { kind: 'error', applied, error };
      break;
    }
    rev = m.rev;
    applied++;
    const seq = m.origin.seq;
    if (opts.me !== null && m.origin.client === opts.me && typeof seq === 'number') {
      // Confirmed (and any older op is implicitly confirmed: envelopes apply in seq order).
      pending = pending.filter((p) => p.seq > seq);
    }
  }
  pending = pending.filter((p) => p.appliedRev === null || p.appliedRev > rev);
  if (applied === 0 && pending === s.pending) {
    return { state: s, outcome: outcome ?? { kind: 'ok', applied: 0 } };
  }
  const view = mirror === s.mirror && pending === s.pending ? s.view : computeView(mirror, pending);
  return {
    state: { ...s, rev, mirror, pending, view },
    outcome: outcome ?? { kind: 'ok', applied },
  };
}

export function addPending(s: DocState, op: PendingOp): DocState {
  const pending = [...s.pending, op].sort((a, b) => a.seq - b.seq);
  return { ...s, pending, view: op.predict === undefined ? s.view : computeView(s.mirror, pending) };
}

/** The engine accepted the envelope at `rev`; confirms it now if the mirror is already there. */
export function markApplied(s: DocState, seq: number, rev: DocRev): DocState {
  const op = s.pending.find((p) => p.seq === seq);
  if (op === undefined) return s;
  if (s.rev !== null && s.rev >= rev) return removePending(s, seq);
  return { ...s, pending: s.pending.map((p) => (p.seq === seq ? { ...p, appliedRev: rev } : p)) };
}

export function removePending(s: DocState, seq: number): DocState {
  const op = s.pending.find((p) => p.seq === seq);
  if (op === undefined) return s;
  const pending = s.pending.filter((p) => p.seq !== seq);
  return { ...s, pending, view: op.predict === undefined ? s.view : computeView(s.mirror, pending) };
}

/** Rejected / lost: drop the op (the view reverts to the mirror) and record the error. */
export function failPending(s: DocState, seq: number, error: LuxRpcError, at: number): DocState {
  const op = s.pending.find((p) => p.seq === seq);
  if (op === undefined) return s;
  const next = removePending(s, seq);
  const errors = [...s.errors, { seq, label: op.label, error, at }].slice(-MAX_EDIT_ERRORS);
  return { ...next, errors };
}

export function markOverdue(s: DocState, seq: number): DocState {
  if (!s.pending.some((p) => p.seq === seq && p.status === 'sent')) return s;
  return { ...s, pending: s.pending.map((p) => (p.seq === seq ? { ...p, status: 'overdue' } : p)) };
}

export function dismissError(s: DocState, seq: number): DocState {
  return { ...s, errors: s.errors.filter((e) => e.seq !== seq) };
}

/** Pending structural ops to draw as ghosts. */
export function ghostsOf(s: DocState): readonly (GhostSpec & { readonly seq: number; readonly overdue: boolean })[] {
  const out: (GhostSpec & { readonly seq: number; readonly overdue: boolean })[] = [];
  for (const p of s.pending)
    if (p.ghost !== undefined) out.push({ ...p.ghost, seq: p.seq, overdue: p.status === 'overdue' });
  return out;
}

/** Reads a JSON pointer from a document (for selectors); undefined if absent. */
export function getPath(doc: unknown, pointer: DocPath): unknown {
  if (pointer === '') return doc;
  let cur: unknown = doc;
  for (const raw of pointer.slice(1).split('/')) {
    const t = raw.replace(/~1/g, '/').replace(/~0/g, '~');
    if (Array.isArray(cur)) {
      if (!/^(0|[1-9]\d*)$/.test(t)) return undefined;
      cur = cur[Number(t)];
    } else if (typeof cur === 'object' && cur !== null && Object.prototype.hasOwnProperty.call(cur, t)) {
      cur = (cur as Record<string, unknown>)[t];
    } else {
      return undefined;
    }
  }
  return cur;
}
