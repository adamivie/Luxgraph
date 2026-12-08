import { describe, expect, it } from 'vitest';

import { type EntityId, type Json } from '../json';
import { applyLocalEdits, nodeJson } from './commands';
import { readGraphJson, type GraphDoc } from './doc';
import { copyFragment, deleteEdits, parseFragment, pasteEdits, remintGraph } from './fragment';
import { type PortType } from './types';

function edge(id: string, from: string, to: string, toPort = 'in'): Json {
  return { id, from: { node: from, port: { Out: 'out' } }, to: { node: to, port: { In: toPort } } };
}

function graph(nodes: readonly [string, number, number][], edges: readonly Json[]): GraphDoc {
  const json = {
    schema: 'luxgraph/graph@1.0.0',
    id: 'G',
    name: 'G',
    kind: 'Content',
    nodes: Object.fromEntries(nodes.map(([id, x, y]) => [id, nodeJson({ id, ty: 'lux.fx.fade@1', pos: [x, y] })])),
    edges: Object.fromEntries(edges.map((e) => [(e as { id: string }).id, e])),
  };
  const r = readGraphJson(json, '/graphs/G');
  if (r === null) throw new Error('fixture');
  return r.graph;
}

function minter(prefix = 'M'): () => EntityId {
  let i = 0;
  return () => `${prefix}${String((i += 1))}`;
}

describe('copy and paste', () => {
  const g = graph(
    [
      ['A', 100, 50],
      ['B', 300, 80],
      ['C', 500, 80],
    ],
    [edge('E1', 'A', 'B'), edge('E2', 'B', 'C')],
  );

  it('keeps only internal edges and positions relative to the fragment origin', () => {
    const f = copyFragment(g, ['A', 'B', 'missing']);
    expect(f.nodes.map((n) => (n as { pos: Json }).pos)).toEqual([
      [0, 0],
      [200, 30],
    ]);
    expect(f.edges).toEqual([edge('E1', 'A', 'B')]);
    expect(parseFragment(JSON.stringify(f))).toEqual(f);
  });

  it('rejects text that is not a fragment', () => {
    expect(parseFragment('hello')).toBeNull();
    expect(parseFragment('{"schema":"other","nodes":[],"edges":[]}')).toBeNull();
    expect(parseFragment('{"schema":"luxgraph/fragment@1","nodes":[{"id":"A"}],"edges":[]}')).toBeNull();
  });

  it('re-mints every id and offsets positions; pasting twice never collides', () => {
    const f = copyFragment(g, ['A', 'B']);
    const mint = minter();
    const first = pasteEdits(f, [1000, 1000], mint);
    const second = pasteEdits(f, [1000, 1000], mint);
    expect(first.nodes).toHaveLength(2);
    expect(new Set([...first.nodes, ...second.nodes]).size).toBe(4);
    const applied = applyLocalEdits(applyLocalEdits(g.raw, first.edits), second.edits);
    const back = readGraphJson(applied, '/graphs/G')?.graph;
    expect(back?.nodes.size).toBe(7);
    expect(back?.edges.size).toBe(4);
    expect(back?.nodes.get(first.nodes[0] ?? '')?.pos).toEqual([1000, 1000]);
  });

  it('deep re-mints inline subgraphs and their internal references', () => {
    const inner = {
      id: 'I',
      nodes: { X: { id: 'X', ty: 't', pos: [0, 0] } },
      edges: { IE: edge('IE', 'X', 'X') },
      exposed: { k: { key: 'k', targets: [{ node: 'X', param: 'p' }] } },
      presets: {
        P: { id: 'P', scope: { Nodes: ['X'] }, values: [{ addr: { Node: { node: 'X', param: 'p' } }, value: 1 }] },
      },
    };
    const out = remintGraph(inner, minter('R')) as unknown as {
      id: string;
      nodes: Record<string, { id: string }>;
      edges: Record<string, { from: { node: string } }>;
      exposed: { k: { targets: { node: string }[] } };
      presets: { P: { scope: { Nodes: string[] }; values: { addr: { Node: { node: string } } }[] } };
    };
    const [nid] = Object.keys(out.nodes);
    expect(nid).not.toBe('X');
    expect(out.id).not.toBe('I');
    expect(Object.values(out.edges)[0]?.from.node).toBe(nid);
    expect(out.exposed.k.targets[0]?.node).toBe(nid);
    expect(out.presets.P.scope.Nodes).toEqual([nid]);
    expect(out.presets.P.values[0]?.addr.Node.node).toBe(nid);
  });
});

describe('delete with reconnect', () => {
  const frame = (): PortType => 'Frame';

  it('plain delete removes only', () => {
    const g = graph([['A', 0, 0]], []);
    expect(deleteEdits(g, ['A', 'nope'], { reconnect: false, mint: minter(), typeOf: frame })).toEqual([
      { kind: 'remove_nodes', nodes: ['A'] },
    ]);
    expect(deleteEdits(g, ['nope'], { reconnect: true, mint: minter(), typeOf: frame })).toEqual([]);
  });

  it('bridges a removed chain from upstream to every downstream input (fan-out)', () => {
    const g = graph(
      [
        ['S', 0, 0],
        ['M1', 0, 0],
        ['M2', 0, 0],
        ['D1', 0, 0],
        ['D2', 0, 0],
      ],
      [edge('E1', 'S', 'M1'), edge('E2', 'M1', 'M2'), edge('E3', 'M2', 'D1'), edge('E4', 'M2', 'D2')],
    );
    const edits = deleteEdits(g, ['M1', 'M2'], { reconnect: true, mint: minter(), typeOf: frame });
    const next = readGraphJson(applyLocalEdits(g.raw, edits), 'x')?.graph;
    const ends = [...(next?.edges.values() ?? [])].map((e) => `${e.from.node}->${e.to.node}`).sort();
    expect(ends).toEqual(['S->D1', 'S->D2']);
  });

  it('does not bridge incompatible types', () => {
    const g = graph(
      [
        ['S', 0, 0],
        ['M', 0, 0],
        ['D', 0, 0],
      ],
      [edge('E1', 'S', 'M'), edge('E2', 'M', 'D')],
    );
    const typeOf = (node: EntityId): PortType => (node === 'S' ? 'Trigger' : 'Frame');
    expect(deleteEdits(g, ['M'], { reconnect: true, mint: minter(), typeOf })).toHaveLength(1);
    const auto = (node: EntityId): PortType => (node === 'S' ? 'Field<Color>' : 'Frame');
    expect(deleteEdits(g, ['M'], { reconnect: true, mint: minter(), typeOf: auto })).toHaveLength(2);
  });
});
