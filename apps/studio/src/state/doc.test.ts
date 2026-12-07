import { type Draft } from 'immer';
import { describe, expect, it } from 'vitest';

import { type DocPatchMsg, LuxRpcError, type PatchOp } from '@/net';

import {
  addPending,
  applyPatchMessages,
  type CanonicalDoc,
  type DocState,
  failPending,
  getPath,
  ghostsOf,
  initialDocState,
  markApplied,
  markOverdue,
  MAX_EDIT_ERRORS,
  type PendingOp,
  resetFromSnapshot,
} from './doc';

const ME = 7;
const opts = { me: ME, acceptFilteredJumps: false };

function patch(rev: number, ops: PatchOp[], origin: Partial<DocPatchMsg['origin']> = {}, base = rev - 1): DocPatchMsg {
  return { rev, base_rev: base, ops, origin: { client: 999, kind: 'script', ...origin } };
}

const setX = (v: number) => (d: Draft<CanonicalDoc>) => {
  (d as Record<string, unknown>)['x'] = v;
};

function pending(seq: number, extra: Partial<PendingOp> = {}): PendingOp {
  return { seq, sentAt: 0, label: `op${seq}`, status: 'sent', appliedRev: null, ...extra };
}

function snap(doc: Record<string, unknown> = { x: 0, list: [] }, rev = 10): DocState {
  return resetFromSnapshot(initialDocState, rev, doc);
}

describe('document mirror', () => {
  it('applies contiguous patches in order and skips already-contained revs', () => {
    const s0 = snap();
    const { state, outcome } = applyPatchMessages(
      s0,
      [
        patch(10, [{ op: 'replace', path: '/x', value: 99 }]), // ≤ rev: skipped (snapshot overlap)
        patch(11, [{ op: 'replace', path: '/x', value: 1 }]),
        patch(12, [{ op: 'add', path: '/list/-', value: 'a' }]),
      ],
      opts,
    );
    expect(outcome).toEqual({ kind: 'ok', applied: 2 });
    expect(state.rev).toBe(12);
    expect(state.mirror).toEqual({ x: 1, list: ['a'] });
    expect(Object.isFrozen(state.mirror)).toBe(true);
  });

  it('reports a gap, keeping everything before it', () => {
    const { state, outcome } = applyPatchMessages(
      snap(),
      [
        patch(11, [{ op: 'replace', path: '/x', value: 1 }]),
        patch(14, [{ op: 'replace', path: '/x', value: 4 }], {}, 13),
      ],
      opts,
    );
    expect(outcome).toEqual({ kind: 'gap', applied: 1, expected: 11, got: 13 });
    expect(state.rev).toBe(11);
    expect(state.mirror['x']).toBe(1);
  });

  it('accepts filtered rev jumps only when allowed', () => {
    const jump: DocPatchMsg = { ...patch(20, [{ op: 'replace', path: '/x', value: 2 }], {}, 15), filtered: true };
    expect(applyPatchMessages(snap(), [jump], opts).outcome.kind).toBe('gap');
    const r = applyPatchMessages(snap(), [jump], { me: ME, acceptFilteredJumps: true });
    expect(r.outcome.kind).toBe('ok');
    expect(r.state.rev).toBe(20);
  });

  it('reports ops that cannot apply as errors', () => {
    const r = applyPatchMessages(snap(), [patch(11, [{ op: 'remove', path: '/nope' }])], opts);
    expect(r.outcome.kind).toBe('error');
    expect(r.state.rev).toBe(10);
  });

  it('treats patches before the first snapshot as a gap', () => {
    expect(applyPatchMessages(initialDocState, [patch(3, [])], opts).outcome).toEqual({
      kind: 'gap',
      applied: 0,
      expected: null,
      got: 2,
    });
  });
});

describe('pending overlay', () => {
  it('keeps view === mirror when no op predicts (UI-P2)', () => {
    const s = addPending(snap(), pending(1));
    expect(s.view).toBe(s.mirror);
  });

  it('shows predictions over the mirror and confirms them by origin.seq', () => {
    let s = addPending(snap(), pending(1, { predict: setX(5) }));
    s = addPending(s, pending(2, { predict: setX(6) }));
    expect(s.view['x']).toBe(6);
    expect(s.mirror['x']).toBe(0);
    // Another client's edit lands underneath; predictions still win in the view.
    s = applyPatchMessages(s, [patch(11, [{ op: 'add', path: '/y', value: 1 }])], opts).state;
    expect(s.view).toEqual({ x: 6, list: [], y: 1 });
    // Our seq 1 is confirmed by its patch.
    s = applyPatchMessages(
      s,
      [patch(12, [{ op: 'replace', path: '/x', value: 5 }], { client: ME, seq: 1 })],
      opts,
    ).state;
    expect(s.pending.map((p) => p.seq)).toEqual([2]);
    expect(s.view['x']).toBe(6);
    s = applyPatchMessages(
      s,
      [patch(13, [{ op: 'replace', path: '/x', value: 6 }], { client: ME, seq: 2 })],
      opts,
    ).state;
    expect(s.pending).toEqual([]);
    expect(s.view).toBe(s.mirror);
  });

  it('a seq from another client never confirms our op', () => {
    let s = addPending(snap(), pending(1, { predict: setX(5) }));
    s = applyPatchMessages(s, [patch(11, [], { client: 3, seq: 1 })], opts).state;
    expect(s.pending).toHaveLength(1);
  });

  it('confirms by applied rev once the mirror reaches it (patch without seq, e.g. coalesced)', () => {
    let s = addPending(snap(), pending(1, { predict: setX(5) }));
    s = markApplied(s, 1, 12);
    expect(s.pending[0]?.appliedRev).toBe(12);
    s = applyPatchMessages(s, [patch(11, [])], opts).state;
    expect(s.pending).toHaveLength(1);
    s = applyPatchMessages(s, [patch(12, [{ op: 'replace', path: '/x', value: 5 }])], opts).state;
    expect(s.pending).toHaveLength(0);
    expect(s.view['x']).toBe(5);
    // Already there: confirmed immediately.
    s = markApplied(addPending(s, pending(2)), 2, 12);
    expect(s.pending).toEqual([]);
  });

  it('a rejection reverts the view to exactly the server state and records the error', () => {
    const s0 = snap();
    let s = addPending(s0, pending(1, { predict: setX(5), label: 'Set x' }));
    const err = new LuxRpcError(-32010, 'validation failed', { code: 'ValidationFailed' }, 'cmd.apply');
    s = failPending(s, 1, err, 123);
    expect(s.view).toBe(s.mirror);
    expect(s.view).toEqual(s0.mirror);
    expect(s.errors).toEqual([{ seq: 1, label: 'Set x', error: err, at: 123 }]);
    for (let i = 0; i < MAX_EDIT_ERRORS + 5; i++) s = failPending(addPending(s, pending(100 + i)), 100 + i, err, i);
    expect(s.errors).toHaveLength(MAX_EDIT_ERRORS);
  });

  it('a resnapshot drops pending ops it already contains and keeps the rest', () => {
    let s = addPending(snap(), pending(1, { predict: setX(5), appliedRev: 15 }));
    s = addPending(s, pending(2, { predict: setX(6) }));
    s = resetFromSnapshot(s, 15, { x: 5, list: [] });
    expect(s.pending.map((p) => p.seq)).toEqual([2]);
    expect(s.view['x']).toBe(6);
  });

  it('skips a prediction that no longer applies', () => {
    const warn = console.warn;
    console.warn = () => undefined;
    try {
      const s = addPending(
        snap(),
        pending(1, {
          predict: (d) => {
            const list = (d as Record<string, unknown>)['missing'] as unknown[];
            list.push(1);
          },
        }),
      );
      expect(s.view).toEqual(s.mirror);
    } finally {
      console.warn = warn;
    }
  });

  it('marks overdue ops and lists ghosts', () => {
    let s = addPending(snap(), pending(1, { ghost: { kind: 'create', path: '/list/0' } }));
    s = markOverdue(s, 1);
    expect(ghostsOf(s)).toEqual([{ kind: 'create', path: '/list/0', seq: 1, overdue: true }]);
  });

  it('converges: random interleavings of predictions and confirmations end at the server state', () => {
    for (let trial = 0; trial < 50; trial++) {
      let s = snap({ x: 0, list: [] }, 0);
      let rev = 0;
      const server: Record<string, unknown> = { x: 0, list: [] };
      for (let seq = 1; seq <= 10; seq++) {
        const v = (trial * 31 + seq * 7) % 13;
        s = addPending(s, pending(seq, { predict: setX(v) }));
        if ((seq + trial) % 3 === 0) {
          // Rejected.
          s = failPending(s, seq, LuxRpcError.client('Timeout', 't', 'cmd.apply'), 0);
          continue;
        }
        rev++;
        server['x'] = v;
        s = applyPatchMessages(
          s,
          [patch(rev, [{ op: 'replace', path: '/x', value: v }], { client: ME, seq })],
          opts,
        ).state;
      }
      expect(s.pending).toEqual([]);
      expect(s.view).toEqual(server);
    }
  });
});

describe('getPath', () => {
  it('reads pointers', () => {
    const d = { a: { 'b/c': [1, { d: 2 }] } };
    expect(getPath(d, '/a/b~1c/1/d')).toBe(2);
    expect(getPath(d, '/a/missing')).toBeUndefined();
    expect(getPath(d, '/a/b~1c/x')).toBeUndefined();
    expect(getPath(d, '')).toBe(d);
  });
});
