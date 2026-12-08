import { describe, expect, it } from 'vitest';

import {
  EMPTY_GRAPH_UI,
  edgePointer,
  existingTarget,
  graphPointer,
  graphSummaries,
  nodeDisplayName,
  nodePointer,
  parsePortKey,
  portKeyJson,
  readGraphAt,
  readGraphJson,
  readGraphUi,
  samePort,
  targetKey,
} from './doc';

/** The example projects' graphs (canonical `lux-model` JSON as saved by the engine). */
const EXAMPLES = import.meta.glob<unknown>('../../../../../examples/*/content/graphs/*.json', {
  eager: true,
  import: 'default',
});

function inlineGraph(id: string, inner: Record<string, unknown>): Record<string, unknown> {
  return { schema: 'luxgraph/graph@1.0.0', id, name: `Inner ${id}`, kind: 'Library', nodes: inner, edges: {} };
}

const DOC = {
  graphs: {
    G1: {
      schema: 'luxgraph/graph@1.0.0',
      id: 'G1',
      name: 'Main',
      kind: 'Content',
      nodes: {
        A: { id: 'A', ty: 'lux.gen.solid@1', label: 'Solid', params: { color: [1, 0, 0, 0] }, pos: [10, 20] },
        H: {
          id: 'H',
          ty: 'lux.struct.subgraph@1',
          pos: [200, 0],
          subgraph: {
            Inline: inlineGraph('I1', {
              H2: {
                id: 'H2',
                ty: 'lux.struct.subgraph@1',
                pos: [0, 0],
                subgraph: { Inline: inlineGraph('I2', { X: { id: 'X', ty: 'lux.fx.fade@1', pos: [5, 5] } }) },
              },
            }),
          },
        },
        L: { id: 'L', ty: 'lux.struct.subgraph@1', pos: [0, 0], subgraph: { Linked: { library: 'LIB' } } },
      },
      edges: {
        E1: { id: 'E1', from: { node: 'A', port: { Out: 'out' } }, to: { node: 'H', port: { In: 'in' } } },
      },
      exposed: {
        amount: {
          key: 'amount',
          label: 'Amount',
          targets: [{ node: 'A', param: 'level', map: { Linear: { lo: 0, hi: 2 } } }],
        },
      },
      presets: {
        P1: {
          id: 'P1',
          name: 'Red',
          scope: { Nodes: ['A'] },
          values: [
            { addr: { Node: { node: 'A', param: 'color' } }, value: [1, 0, 0, 0] },
            { addr: { Exposed: 'amount' }, value: null },
          ],
          color: [255, 0, 0],
        },
      },
      interface: { inputs: [], outputs: [{ key: 'out', ty: { Exact: 'Frame' }, label: 'Out', required: true }] },
      ui: {
        schema: 'luxgraph/ui-graph@1',
        comments: [],
        frames: [],
        collapsed: ['A'],
        viewport: { x: 1, y: 2, zoom: 0.5 },
      },
    },
    LIB: { id: 'LIB', name: 'Library', kind: 'Library', nodes: {}, edges: {} },
    g1: { name: 'Untitled', kind: 'Content', nodes: {} },
  },
};

describe('readGraphJson', () => {
  it('reads every example graph without issues', () => {
    const entries = Object.entries(EXAMPLES);
    expect(entries.length).toBeGreaterThan(4);
    for (const [file, json] of entries) {
      const read = readGraphJson(json, `/graphs/${file}`);
      expect(read, file).not.toBeNull();
      expect(read?.issues, file).toEqual([]);
      expect(read?.graph.nodes.size, file).toBeGreaterThan(0);
      for (const e of read?.graph.edges.values() ?? []) {
        expect(read?.graph.nodes.has(e.from.node), file).toBe(true);
        expect(read?.graph.nodes.has(e.to.node), file).toBe(true);
      }
    }
  });

  it('reads nodes, edges, exposed params, presets, interface and ui', () => {
    const read = readGraphJson(DOC.graphs.G1, '/graphs/G1');
    expect(read?.issues).toEqual([]);
    const g = read?.graph;
    expect(g?.name).toBe('Main');
    expect(g?.nodes.get('A')).toMatchObject({ ty: 'lux.gen.solid@1', label: 'Solid', pos: [10, 20], bypass: false });
    expect(g?.nodes.get('L')?.subgraph).toEqual({ kind: 'linked', library: 'LIB' });
    expect(g?.nodes.get('H')?.subgraph?.kind).toBe('inline');
    expect(g?.edges.get('E1')).toEqual({
      id: 'E1',
      from: { node: 'A', port: { dir: 'out', key: 'out' } },
      to: { node: 'H', port: { dir: 'in', key: 'in' } },
    });
    expect(g?.exposed[0]?.targets[0]?.map).toEqual({ kind: 'linear', lo: 0, hi: 2 });
    expect(g?.presets[0]).toMatchObject({ name: 'Red', scope: { kind: 'nodes', nodes: ['A'] }, color: [255, 0, 0] });
    expect(g?.presets[0]?.values[1]).toEqual({ addr: { kind: 'exposed', key: 'amount' }, value: null });
    expect(g?.interface.outputs[0]?.required).toBe(true);
    expect(g?.ui.collapsed).toEqual(['A']);
    expect(g?.ui.viewport).toEqual({ x: 1, y: 2, zoom: 0.5 });
  });

  it('reports malformed entities instead of dropping them silently', () => {
    const read = readGraphJson(
      {
        id: 'G',
        kind: 'Weird',
        nodes: { N: { pos: [0, 0] }, M: { ty: 'lux.gen.solid@1', id: 'other', pos: 'x', params: { a: 1 } } },
        edges: { E: { from: { node: 'M', port: { In: 'x' } }, to: { node: 'Z', port: { Out: 'y' } } }, F: { from: 1 } },
      },
      '/graphs/G',
    );
    const paths = read?.issues.map((i) => i.path) ?? [];
    expect(paths).toEqual(
      expect.arrayContaining([
        '/graphs/G/kind',
        '/graphs/G/nodes/N',
        '/graphs/G/nodes/M/id',
        '/graphs/G/nodes/M/pos',
        '/graphs/G/edges/E',
        '/graphs/G/edges/F',
      ]),
    );
    expect(read?.graph.kind).toBe('Content');
    expect(read?.graph.nodes.has('N')).toBe(false);
    expect(read?.graph.nodes.get('M')?.pos).toEqual([0, 0]);
  });

  it('memoizes per JSON identity so untouched nodes keep their object', () => {
    const a = readGraphJson(DOC.graphs.G1, '/graphs/G1');
    expect(readGraphJson(DOC.graphs.G1, '/graphs/G1')).toBe(a);
    const changed = { ...DOC.graphs.G1, name: 'Renamed' };
    const b = readGraphJson(changed, '/graphs/G1');
    expect(b).not.toBe(a);
    expect(b?.graph.nodes.get('A')).toBe(a?.graph.nodes.get('A'));
  });

  it('takes the id from the path when the JSON has none', () => {
    expect(readGraphJson(DOC.graphs.g1, '/graphs/g1')?.graph.id).toBe('g1');
    expect(readGraphJson('nope', '/graphs/x')).toBeNull();
  });
});

describe('targets and pointers', () => {
  it('reads nested inline targets and pops to the deepest existing level', () => {
    expect(readGraphAt(DOC, { root: 'G1', chain: ['H', 'H2'] })?.graph.nodes.has('X')).toBe(true);
    expect(readGraphAt(DOC, { root: 'G1', chain: ['L'] })).toBeNull();
    expect(readGraphAt(DOC, { root: 'nope', chain: [] })).toBeNull();
    expect(existingTarget(DOC, { root: 'G1', chain: ['H', 'gone'] })).toEqual({ root: 'G1', chain: ['H'] });
    expect(existingTarget(DOC, { root: 'gone', chain: [] })).toBeNull();
  });

  it('builds pointers through inline subgraphs with RFC 6901 escaping', () => {
    const t = { root: 'G1', chain: ['H', 'H2'] };
    expect(graphPointer(t)).toBe('/graphs/G1/nodes/H/subgraph/Inline/nodes/H2/subgraph/Inline');
    expect(nodePointer(t, 'X')).toBe('/graphs/G1/nodes/H/subgraph/Inline/nodes/H2/subgraph/Inline/nodes/X');
    expect(edgePointer({ root: 'a/b', chain: [] }, 'e~1')).toBe('/graphs/a~1b/edges/e~01');
    expect(targetKey(t)).toBe('G1/H/H2');
  });

  it('round-trips port keys', () => {
    for (const k of [
      { dir: 'out', key: 'out' },
      { dir: 'in', key: 'a' },
      { dir: 'param', key: 'level' },
    ] as const) {
      expect(parsePortKey(portKeyJson(k))).toEqual(k);
      expect(samePort(k, k)).toBe(true);
    }
    expect(parsePortKey({ Out: '' })).toBeNull();
    expect(parsePortKey({ Weird: 'x' })).toBeNull();
    expect(parsePortKey({ Out: 'a', In: 'b' })).toBeNull();
  });

  it('summarizes graphs sorted by name', () => {
    expect(graphSummaries(DOC).map((g) => [g.id, g.name, g.nodeCount])).toEqual([
      ['LIB', 'Library', 0],
      ['G1', 'Main', 3],
      ['g1', 'Untitled', 0],
    ]);
    expect(graphSummaries(null)).toEqual([]);
  });

  it('names nodes by label, descriptor label, then type', () => {
    const n = readGraphJson(DOC.graphs.G1, '/graphs/G1')?.graph.nodes.get('H');
    if (n === undefined) throw new Error('missing node');
    expect(nodeDisplayName(n, 'Subgraph')).toBe('Subgraph');
    expect(nodeDisplayName(n, undefined)).toBe('lux.struct.subgraph@1');
    expect(nodeDisplayName({ ...n, label: 'Mine' }, 'Subgraph')).toBe('Mine');
  });
});

describe('readGraphUi', () => {
  it('reads foreign or missing blobs as empty and filters bad entries', () => {
    expect(readGraphUi(null)).toBe(EMPTY_GRAPH_UI);
    expect(readGraphUi({ schema: 'other' })).toBe(EMPTY_GRAPH_UI);
    const ui = readGraphUi({
      schema: 'luxgraph/ui-graph@1',
      comments: [{ id: 'c', pos: [0, 0], size: [10, 10], text: 'hi' }, { id: 'bad' }],
      frames: [{ id: 'f', title: 'F', nodes: ['A', 3] }],
      collapsed: ['A', 1],
      viewport: { x: 0, y: 0, zoom: 0 },
    });
    expect(ui.comments).toEqual([{ id: 'c', pos: [0, 0], size: [10, 10], text: 'hi', color: null }]);
    expect(ui.frames).toEqual([{ id: 'f', title: 'F', color: null, nodes: ['A'] }]);
    expect(ui.collapsed).toEqual(['A']);
    expect(ui.viewport).toBeNull();
  });
});
