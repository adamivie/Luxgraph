import { describe, expect, it } from 'vitest';

import { demoGraphs, expandGraphCommand } from '../mock-engine/mockGraph';

const doc = (): Record<string, unknown> => ({ graphs: demoGraphs() });
const graph = (args: Record<string, unknown>) => ({ kind: 'graph', args: { graph: 'g2', ...args } });

describe('mock graph commands', () => {
  it('ignores non-graph commands', () => {
    expect(expandGraphCommand(doc(), { kind: 'stage', args: {} })).toBeNull();
    expect(expandGraphCommand(doc(), null)).toBeNull();
  });

  it('removes nodes with their incident edges', () => {
    const sets = expandGraphCommand(doc(), graph({ op: 'remove_nodes', nodes: ['n2'] }));
    expect(sets?.map((s) => [s.path, s.value])).toEqual([
      ['/graphs/g2/edges/e1', undefined],
      ['/graphs/g2/edges/e2', undefined],
      ['/graphs/g2/nodes/n2', undefined],
    ]);
  });

  it('replaces the edge into the same input on connect and rejects bad wires', () => {
    const edge = { id: 'e9', from: { node: 'n4', port: { Out: 'out' } }, to: { node: 'n2', port: { In: 'in' } } };
    const sets = expandGraphCommand(doc(), graph({ op: 'connect', edge }));
    expect(sets?.map((s) => s.path)).toEqual(['/graphs/g2/edges/e1', '/graphs/g2/edges/e9']);
    expect(sets?.[0]?.value).toBeUndefined();
    expect(() =>
      expandGraphCommand(
        doc(),
        graph({ op: 'connect', edge: { ...edge, from: { node: 'zz', port: { Out: 'out' } } } }),
      ),
    ).toThrow(/unknown node/);
    expect(() =>
      expandGraphCommand(doc(), graph({ op: 'connect', edge: { ...edge, to: { node: 'n2', port: { Out: 'out' } } } })),
    ).toThrow(/input/);
  });

  it('resets a param with null and creates the params object on first set', () => {
    const d = doc();
    expect(expandGraphCommand(d, graph({ op: 'set_param', node: 'n1', param: 'speed', value: null }))).toEqual([]);
    const sets = expandGraphCommand(d, graph({ op: 'set_param', node: 'n1', param: 'speed', value: 2 }));
    expect(sets).toEqual([{ path: '/graphs/g2/nodes/n1/params/speed', value: 2 }]);
    const g2 = (d['graphs'] as Record<string, { nodes: Record<string, { params: Record<string, unknown> }> }>)['g2'];
    if (g2?.nodes['n1'] !== undefined) g2.nodes['n1'].params = { speed: 2 };
    expect(expandGraphCommand(d, graph({ op: 'set_param', node: 'n1', param: 'speed', value: null }))).toEqual([
      { path: '/graphs/g2/nodes/n1/params/speed', value: undefined },
    ]);
  });

  it('moves, bypasses, adds and refuses unknown graphs or duplicate nodes', () => {
    expect(expandGraphCommand(doc(), graph({ op: 'move_nodes', moves: [{ node: 'n1', pos: [5, 6] }] }))).toEqual([
      { path: '/graphs/g2/nodes/n1/pos', value: [5, 6] },
    ]);
    expect(expandGraphCommand(doc(), graph({ op: 'set_bypass', node: 'n1', bypass: true }))).toEqual([
      { path: '/graphs/g2/nodes/n1/bypass', value: true },
    ]);
    expect(() => expandGraphCommand(doc(), graph({ op: 'add_node', node: { id: 'n1', ty: 'x' } }))).toThrow(/exists/);
    expect(() =>
      expandGraphCommand(doc(), { kind: 'graph', args: { op: 'set_bypass', graph: 'nope', node: 'n1' } }),
    ).toThrow(/unknown graph/);
  });

  it('groups nodes into an inline subgraph and explodes it back', () => {
    const d = doc();
    const sets =
      expandGraphCommand(d, graph({ op: 'group_into_subgraph', nodes: ['n2'], host: 'h1', name: 'G' })) ?? [];
    const host = sets.find((s) => s.path === '/graphs/g2/nodes/h1')?.value as {
      subgraph: { Inline: { nodes: Record<string, unknown>; interface: { inputs: unknown[]; outputs: unknown[] } } };
    };
    expect(Object.keys(host.subgraph.Inline.nodes)).toEqual(['n2']);
    expect(host.subgraph.Inline.interface.inputs).toHaveLength(1);
    expect(host.subgraph.Inline.interface.outputs).toHaveLength(1);
    // Crossing edges are rewired to the host.
    const e1 = sets.find((s) => s.path === '/graphs/g2/edges/e1')?.value as { to: { node: string } };
    expect(e1.to.node).toBe('h1');

    // Apply the sets, then explode.
    const g2 = (d['graphs'] as Record<string, Record<string, Record<string, unknown>>>)['g2'];
    if (g2 === undefined) throw new Error('no g2');
    for (const s of sets) {
      const [, , , coll, id] = s.path.split('/');
      if (coll === undefined || id === undefined) continue;
      const c = g2[coll] ?? {};
      if (s.value === undefined) Reflect.deleteProperty(c, id);
      else c[id] = s.value;
      g2[coll] = c;
    }
    const back = expandGraphCommand(d, graph({ op: 'explode_subgraph', node: 'h1' })) ?? [];
    const e1Back = back.find((s) => s.path === '/graphs/g2/edges/e1')?.value as { to: { node: string } };
    expect(e1Back.to.node).toBe('n2');
    expect(back.at(-1)).toEqual({ path: '/graphs/g2/nodes/h1', value: undefined });
  });
});
