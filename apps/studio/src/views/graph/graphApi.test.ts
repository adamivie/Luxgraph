import { describe, expect, it } from 'vitest';

import { builtinCatalogue, type NodeDescriptor } from '@/model';

import {
  diagnosticsAt,
  indexDiagnostics,
  REMEMBERED_USER_TYPES,
  UserTypeMemory,
  withRememberedTypes,
} from './graphApi';

function builtin(): NodeDescriptor {
  const d = builtinCatalogue().all[0];
  if (d === undefined) throw new Error('empty built-in catalogue');
  return d;
}

const user = (n: number): NodeDescriptor => ({
  ...builtin(),
  ty: `user.shader:${String(n)}`,
  label: `Shader ${String(n)}`,
});

describe('UserTypeMemory', () => {
  it('remembers user types only and publishes a new snapshot per addition', () => {
    const memory = new UserTypeMemory();
    let calls = 0;
    const unsub = memory.subscribe(() => {
      calls++;
    });
    const empty = memory.snapshot();
    memory.remember([builtin(), user(1)]);
    const first = memory.snapshot();
    expect(first).not.toBe(empty);
    expect([...first.keys()]).toEqual(['user.shader:1']);
    expect(calls).toBe(1);
    // Nothing new: same snapshot, no notification.
    memory.remember([user(1), builtin()]);
    expect(memory.snapshot()).toBe(first);
    expect(calls).toBe(1);
    unsub();
    memory.remember([user(2)]);
    expect(calls).toBe(1);
    expect(memory.snapshot().has('user.shader:2')).toBe(true);
  });

  it('keeps the most recently seen types (LRU)', () => {
    const memory = new UserTypeMemory();
    for (let i = 0; i < REMEMBERED_USER_TYPES; i++) memory.remember([user(i)]);
    memory.remember([user(0)]); // seen again: now the newest
    memory.remember([user(REMEMBERED_USER_TYPES)]);
    const snap = memory.snapshot();
    expect(snap.size).toBe(REMEMBERED_USER_TYPES);
    expect(snap.has('user.shader:0')).toBe(true);
    expect(snap.has('user.shader:1')).toBe(false);
    expect(snap.has(`user.shader:${String(REMEMBERED_USER_TYPES)}`)).toBe(true);
  });
});

describe('withRememberedTypes', () => {
  it('falls back to remembered descriptors for lookups only', () => {
    const base = builtinCatalogue();
    expect(withRememberedTypes(base, new Map())).toBe(base);
    const remembered = new Map([[user(7).ty, user(7)]]);
    const cat = withRememberedTypes(base, remembered);
    expect(cat.get('user.shader:7')?.label).toBe('Shader 7');
    expect(cat.get(builtin().ty)).toBe(base.get(builtin().ty));
    // The palette lists what the engine reports, never remembered types.
    expect(cat.all).toBe(base.all);
    expect(cat.categories).toBe(base.categories);
  });
});

describe('diagnosticsAt (M1c-C1 X1)', () => {
  const diag = (target: string, code = 'E0001') => ({
    diagnostic: { severity: 'Error' as const, code, message: 'm', target },
    fixes: [{ label: 'Fix', commands: [] }],
  });
  const all = indexDiagnostics(
    'G',
    [
      diag('/graphs/G/nodes/A'),
      diag('/graphs/G/nodes/H/subgraph/Inline/nodes/X/params/p', 'E0002'),
      diag('/graphs/G/nodes/H/subgraph/Inline/edges/E', 'E0003'),
      diag('/graphs/G/nodes/H/subgraph/Inline/nodes/H2/subgraph/Inline/nodes/Y', 'E0004'),
    ],
    [],
  );

  it('keeps the root index as is', () => {
    expect(diagnosticsAt(all, { root: 'G', chain: [] })).toBe(all);
    // At the root, inner diagnostics badge their host node.
    expect(all.byNode.get('H')?.map((d) => d.diagnostic.code)).toEqual(['E0002', 'E0003', 'E0004']);
  });

  it('indexes the inner nodes and edges of an inline target, nested ones under their host', () => {
    const inner = diagnosticsAt(all, { root: 'G', chain: ['H'] });
    expect(inner.all.map((d) => d.diagnostic.code)).toEqual(['E0002', 'E0003', 'E0004']);
    expect(inner.byNode.get('X')?.[0]?.diagnostic.code).toBe('E0002');
    expect(inner.byEdge.get('E')?.[0]?.diagnostic.code).toBe('E0003');
    expect(inner.byNode.get('H2')?.[0]?.diagnostic.code).toBe('E0004');
    expect(inner.byNode.has('A')).toBe(false);
    const deeper = diagnosticsAt(all, { root: 'G', chain: ['H', 'H2'] });
    expect([...deeper.byNode.keys()]).toEqual(['Y']);
  });
});
