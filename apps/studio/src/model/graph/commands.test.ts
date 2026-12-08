import { describe, expect, it } from 'vitest';

import { type Json } from '../json';
import {
  applyLocalEdits,
  editAt,
  editLabel,
  edgeJson,
  graphCommand,
  graphCommandAt,
  type LocalEdit,
  nodeJson,
} from './commands';
import { type GraphDoc, readGraphAt, readGraphJson } from './doc';

const out = (key: string) => ({ dir: 'out', key }) as const;
const inp = (key: string) => ({ dir: 'in', key }) as const;

function graphJson(id: string, nodes: Record<string, Json>, edges: Record<string, Json> = {}): Record<string, Json> {
  return { schema: 'luxgraph/graph@1.0.0', id, name: id, kind: 'Content', nodes, edges };
}

const INNER2 = graphJson('I2', {
  X: nodeJson({ id: 'X', ty: 'lux.fx.fade@1', pos: [0, 0] }),
  Y: nodeJson({ id: 'Y', ty: 'lux.fx.fade@1', pos: [100, 0] }),
});
const INNER1 = graphJson('I1', {
  H2: {
    ...(nodeJson({ id: 'H2', ty: 'lux.struct.subgraph@1', pos: [0, 0] }) as Record<string, Json>),
    subgraph: { Inline: INNER2 },
  },
  Z: nodeJson({ id: 'Z', ty: 'lux.fx.fade@1', pos: [0, 50] }),
});
const OUTER = graphJson('G', {
  A: nodeJson({ id: 'A', ty: 'lux.gen.solid@1', pos: [0, 0] }),
  H: {
    ...(nodeJson({ id: 'H', ty: 'lux.struct.subgraph@1', pos: [200, 0] }) as Record<string, Json>),
    subgraph: { Inline: INNER1 },
  },
});
const VIEW = { graphs: { G: OUTER } };

function outer(): GraphDoc {
  const r = readGraphJson(OUTER, '/graphs/G');
  if (r === null) throw new Error('fixture does not read');
  return r.graph;
}

const EDITS: readonly LocalEdit[] = [
  { kind: 'add_node', node: nodeJson({ id: 'N', ty: 'lux.fx.fade@1', pos: [5, 6] }) },
  { kind: 'connect', edge: { id: 'E1', from: { node: 'X', port: out('out') }, to: { node: 'N', port: inp('in') } } },
  { kind: 'move_nodes', moves: [{ node: 'X', pos: [7, 8] }] },
  { kind: 'set_bypass', node: 'Y', bypass: true },
];

describe('editAt', () => {
  it('emits native graph ops for a document graph', () => {
    const cmds = editAt({ root: 'G', chain: [] }, outer(), [
      { kind: 'move_nodes', moves: [{ node: 'A', pos: [1, 2] }] },
      { kind: 'set_param', node: 'A', param: 'level', value: 0.5 },
      { kind: 'set_label', node: 'A', label: 'Key' },
      { kind: 'remove_nodes', nodes: [] },
    ]);
    expect(cmds).toEqual([
      graphCommand({ op: 'move_nodes', graph: 'G', moves: [{ node: 'A', pos: [1, 2] }] }),
      graphCommand({ op: 'set_param', graph: 'G', node: 'A', param: 'level', value: 0.5 }),
      { kind: 'set', args: { path: '/graphs/G/nodes/A/label', value: 'Key' } },
    ]);
  });

  it('sets inline params through the generic set on the inner pointer', () => {
    const cmds = editAt({ root: 'G', chain: ['H', 'H2'] }, outer(), [
      { kind: 'set_param', node: 'X', param: 'a/b', value: null },
    ]);
    expect(cmds).toEqual([
      {
        kind: 'set',
        args: { path: '/graphs/G/nodes/H/subgraph/Inline/nodes/H2/subgraph/Inline/nodes/X/params/a~1b', value: null },
      },
    ]);
  });

  it.each([
    [['H'], INNER1, 'Z'],
    [['H', 'H2'], INNER2, 'Y'],
  ] as const)('rewrites inline graph at depth %j exactly as the native op would', (chain, inner, bypassed) => {
    // X lives two levels down, so wiring and moving it only applies to the depth-2 target.
    const edits: LocalEdit[] = EDITS.filter(
      (e) => chain.length === 2 || (e.kind !== 'connect' && e.kind !== 'move_nodes'),
    ).map((e) => (e.kind === 'set_bypass' ? { ...e, node: bypassed } : e));
    const cmds = editAt({ root: 'G', chain }, outer(), edits);
    expect(cmds).toHaveLength(1);
    const cmd = cmds[0];
    if (cmd?.kind !== 'graph') throw new Error('expected one graph command');
    const args = cmd.args as { op: string; graph: string; node: string; subgraph: { Inline: Record<string, Json> } };
    expect(args.op).toBe('set_subgraph');
    expect(args.graph).toBe('G');
    expect(args.node).toBe('H');
    // Apply the rewrite to the document and read the target back: equal to the edits applied directly.
    const nextOuter = {
      ...OUTER,
      nodes: {
        ...(OUTER['nodes'] as Record<string, Json>),
        H: { ...((OUTER['nodes'] as Record<string, Record<string, Json>>)['H'] ?? {}), subgraph: args.subgraph },
      },
    };
    const viaRewrite = readGraphAt({ graphs: { G: nextOuter } }, { root: 'G', chain });
    const direct = readGraphJson(applyLocalEdits(inner, edits), 'x');
    expect(viaRewrite?.graph.raw['nodes']).toEqual(direct?.graph.raw['nodes']);
    expect(viaRewrite?.graph.raw['edges']).toEqual(direct?.graph.raw['edges']);
    // The untouched sibling levels survive.
    expect(readGraphAt({ graphs: { G: nextOuter } }, { root: 'G', chain: [] })?.graph.nodes.has('A')).toBe(true);
    expect(readGraphAt(VIEW, { root: 'G', chain })).not.toBeNull();
  });
});

describe('editAt with graph.at.v1 (M1c-C1 X1)', () => {
  it('emits the native ops addressed with the host chain, never a set_subgraph rewrite', () => {
    const chain = ['H', 'H2'];
    const cmds = editAt(
      { root: 'G', chain },
      outer(),
      [
        ...EDITS,
        { kind: 'set_param', node: 'X', param: 'amount', value: 0.25 },
        { kind: 'disconnect', edge: 'E1' },
        { kind: 'remove_nodes', nodes: ['N'] },
        { kind: 'set_label', node: 'X', label: 'Inner' },
      ],
      { nativeAt: true },
    );
    expect(cmds).toEqual([
      {
        kind: 'graph',
        args: { op: 'add_node', graph: 'G', node: EDITS[0]?.kind === 'add_node' ? EDITS[0].node : null, at: chain },
      },
      {
        kind: 'graph',
        args: {
          op: 'connect',
          graph: 'G',
          edge: edgeJson({ id: 'E1', from: { node: 'X', port: out('out') }, to: { node: 'N', port: inp('in') } }),
          at: chain,
        },
      },
      { kind: 'graph', args: { op: 'move_nodes', graph: 'G', moves: [{ node: 'X', pos: [7, 8] }], at: chain } },
      { kind: 'graph', args: { op: 'set_bypass', graph: 'G', node: 'Y', bypass: true, at: chain } },
      { kind: 'graph', args: { op: 'set_param', graph: 'G', node: 'X', param: 'amount', value: 0.25, at: chain } },
      { kind: 'graph', args: { op: 'disconnect', graph: 'G', edge: 'E1', at: chain } },
      { kind: 'graph', args: { op: 'remove_nodes', graph: 'G', nodes: ['N'], at: chain } },
      {
        kind: 'set',
        args: { path: '/graphs/G/nodes/H/subgraph/Inline/nodes/H2/subgraph/Inline/nodes/X/label', value: 'Inner' },
      },
    ]);
    expect(JSON.stringify(cmds)).not.toContain('set_subgraph');
  });

  it('is identical to the older path at the root', () => {
    const edits: LocalEdit[] = [{ kind: 'move_nodes', moves: [{ node: 'A', pos: [1, 2] }] }];
    expect(editAt({ root: 'G', chain: [] }, outer(), edits, { nativeAt: true })).toEqual(
      editAt({ root: 'G', chain: [] }, outer(), edits),
    );
  });

  it('keeps the set_subgraph rewrite without the feature', () => {
    const cmds = editAt({ root: 'G', chain: ['H'] }, outer(), [{ kind: 'set_bypass', node: 'Z', bypass: true }], {
      nativeAt: false,
    });
    expect(cmds).toHaveLength(1);
    expect((cmds[0]?.args as { op: string }).op).toBe('set_subgraph');
  });
});

describe('applyLocalEdits', () => {
  it('replaces the edge already feeding an input (one edge per input)', () => {
    const g = applyLocalEdits(INNER2, [
      {
        kind: 'connect',
        edge: { id: 'E1', from: { node: 'X', port: out('out') }, to: { node: 'Y', port: inp('in') } },
      },
      {
        kind: 'connect',
        edge: { id: 'E2', from: { node: 'X', port: out('alt') }, to: { node: 'Y', port: inp('in') } },
      },
    ]);
    expect(Object.keys(g['edges'] as Record<string, Json>)).toEqual(['E2']);
  });

  it('drops incident edges with removed nodes and resets null params', () => {
    const g = applyLocalEdits(INNER2, [
      { kind: 'set_param', node: 'Y', param: 'k', value: 2 },
      {
        kind: 'connect',
        edge: { id: 'E1', from: { node: 'X', port: out('out') }, to: { node: 'Y', port: inp('in') } },
      },
      { kind: 'remove_nodes', nodes: ['X'] },
      { kind: 'set_label', node: 'Y', label: 'Kept' },
    ]);
    expect(g['edges']).toEqual({});
    expect((g['nodes'] as Record<string, Record<string, Json>>)['Y']).toMatchObject({
      params: { k: 2 },
      label: 'Kept',
    });
    const reset = applyLocalEdits(g, [{ kind: 'set_param', node: 'Y', param: 'k', value: null }]);
    expect((reset['nodes'] as Record<string, Record<string, Json>>)['Y']?.['params']).toEqual({});
  });

  it('refuses invalid edits', () => {
    expect(() => applyLocalEdits(INNER2, [{ kind: 'remove_nodes', nodes: ['nope'] }])).toThrow();
    expect(() =>
      applyLocalEdits(INNER2, [{ kind: 'add_node', node: nodeJson({ id: 'X', ty: 't', pos: [0, 0] }) }]),
    ).toThrow();
    expect(() => applyLocalEdits(INNER2, [{ kind: 'disconnect', edge: 'nope' }])).toThrow();
  });
});

describe('builders', () => {
  it('build canonical node and edge JSON', () => {
    expect(nodeJson({ id: 'N', ty: 't@1', pos: [1, 2] })).toEqual({
      id: 'N',
      ty: 't@1',
      label: null,
      params: {},
      bypass: false,
      on_error: null,
      pos: [1, 2],
    });
    expect(
      edgeJson({ id: 'E', from: { node: 'A', port: out('o') }, to: { node: 'B', port: { dir: 'param', key: 'p' } } }),
    ).toEqual({
      id: 'E',
      from: { node: 'A', port: { Out: 'o' } },
      to: { node: 'B', port: { Param: 'p' } },
    });
  });

  it('labels undo entries', () => {
    expect(
      editLabel([
        {
          kind: 'move_nodes',
          moves: [
            { node: 'A', pos: [0, 0] },
            { node: 'B', pos: [0, 0] },
          ],
        },
      ]),
    ).toBe('Move 2 nodes');
    expect(editLabel([{ kind: 'remove_nodes', nodes: ['A'] }])).toBe('Delete node');
    expect(editLabel([])).toBe('Edit graph');
  });
});

describe('graphCommandAt (M1c-C1 X1)', () => {
  it('omits `at` for the document graph and adds it as a sibling of `op` inside an inline subgraph', () => {
    const op = { op: 'remove_node', graph: 'G', node: 'X' } as const;
    expect(graphCommandAt(op, [])).toEqual(graphCommand(op));
    expect(graphCommandAt(op, ['H', 'H2'])).toEqual({
      kind: 'graph',
      args: { op: 'remove_node', graph: 'G', node: 'X', at: ['H', 'H2'] },
    });
  });

  it('carries materialize_converter like any other op', () => {
    expect(graphCommandAt({ op: 'materialize_converter', graph: 'G', edge: 'E' }, ['H'])).toEqual({
      kind: 'graph',
      args: { op: 'materialize_converter', graph: 'G', edge: 'E', at: ['H'] },
    });
  });
});
