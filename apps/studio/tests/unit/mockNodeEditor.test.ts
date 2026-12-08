import { describe, expect, it } from 'vitest';

import { decodeTelemetryFrames, isTelemetryError } from '@/preview';

import { demoGraphs, expandGraphCommand } from '../mock-engine/mockGraph';
import { expandProjectNodePresetCommand, telemetryFramesPayload, telemetryLayout } from '../mock-engine/mockNodeEditor';

// The mock engine's M1c-C1 node editor surface (nodeeditor agent): GraphEdit.at, materialize_converter,
// project node preset commands, synthetic telemetry.

function docWith(graphs: Record<string, unknown>): Record<string, unknown> {
  return { graphs, project: { id: 'p1', name: 'Demo' } };
}

describe('mock node editor', () => {
  it('applies graph ops inside an inline subgraph through at', () => {
    const inner = {
      id: 'in',
      nodes: { x: { id: 'x', ty: 'lux.fx.brightness@1', params: {}, pos: [0, 0] } },
      edges: {},
    };
    const doc = docWith({
      G: {
        id: 'G',
        nodes: { H: { id: 'H', ty: 'lux.subgraph@1', subgraph: { Inline: inner }, params: {} } },
        edges: {},
      },
    });
    const sets = expandGraphCommand(doc, {
      kind: 'graph',
      args: { op: 'set_label', graph: 'G', node: 'x', label: 'Inner', at: ['H'] },
    });
    expect(sets).toEqual([{ path: '/graphs/G/nodes/H/subgraph/Inline/nodes/x/label', value: 'Inner' }]);
    expect(() =>
      expandGraphCommand(doc, {
        kind: 'graph',
        args: { op: 'set_label', graph: 'G', node: 'x', label: 'y', at: ['x'] },
      }),
    ).toThrow(/unknown node x/);
    expect(() =>
      expandGraphCommand(doc, { kind: 'graph', args: { op: 'remove_graph', graph: 'G', at: ['H'] } }),
    ).toThrow(/cannot target an inline subgraph/);
  });

  it('materializes an auto conversion with derived ids', () => {
    const graphs = demoGraphs();
    const node = (id: string, ty: string, x: number): Record<string, unknown> => ({ id, ty, params: {}, pos: [x, 0] });
    const doc = docWith({
      ...graphs,
      g3: {
        id: 'g3',
        nodes: { f: node('f', 'lux.gen.gradient@1', 0), h: node('h', 'lux.conv.project@1', 400) },
        edges: { w: { id: 'w', from: { node: 'f', port: { Out: 'out' } }, to: { node: 'h', port: { In: 'in' } } } },
      },
    });
    const sets = expandGraphCommand(doc, {
      kind: 'graph',
      args: { op: 'materialize_converter', graph: 'g3', edge: 'w' },
    });
    expect(sets?.map((s) => s.path)).toEqual([
      '/graphs/g3/edges/w',
      '/graphs/g3/nodes/w.conv0',
      '/graphs/g3/edges/w.e0',
      '/graphs/g3/edges/w.e1',
    ]);
    expect(sets?.[0]?.value).toBeUndefined();
    // 400 apart is too close for a card in between: a row under the wire, as the engine lays it out.
    expect(sets?.[1]?.value).toMatchObject({ ty: 'lux.conv.field_to_tex@1', pos: [200, 320] });
    // A Rasterize alone gets no node (the frame input rasterizes itself), like the engine.
    const free = docWith({
      ...graphs,
      g4: {
        id: 'g4',
        nodes: { f: node('f', 'lux.conv.gray@1', 0), h: node('h', 'lux.fx.blur@1', 400) },
        edges: { w: { id: 'w', from: { node: 'f', port: { Out: 'out' } }, to: { node: 'h', port: { In: 'in' } } } },
      },
    });
    expect(() =>
      expandGraphCommand(free, { kind: 'graph', args: { op: 'materialize_converter', graph: 'g4', edge: 'w' } }),
    ).toThrow(/needs no converter node/);
    // An exact wire has nothing to materialize.
    expect(() =>
      expandGraphCommand(doc, { kind: 'graph', args: { op: 'materialize_converter', graph: 'g2', edge: 'e2' } }),
    ).toThrow(/no automatic conversion/);
  });

  it('saves and deletes project node presets, checking the name length', () => {
    const doc = docWith({});
    const preset = { id: 'np1', ty: 'lux.fx.brightness@1', name: 'Bright', values: { amount: 2 } };
    const sets = expandProjectNodePresetCommand(doc, { kind: 'project', args: { op: 'save_node_preset', preset } });
    expect(sets?.map((s) => s.path)).toEqual(['/project/node_presets', '/project/node_presets/np1']);
    expect(sets?.[1]?.value).toEqual({ ...preset, tags: [] });
    expect(() =>
      expandProjectNodePresetCommand(doc, {
        kind: 'project',
        args: { op: 'save_node_preset', preset: { ...preset, name: 'x'.repeat(257) } },
      }),
    ).toThrow(/1–256 UTF-8 bytes/);
    const saved = { ...doc, project: { id: 'p1', node_presets: { np1: preset } } };
    expect(
      expandProjectNodePresetCommand(saved, { kind: 'project', args: { op: 'delete_node_preset', preset: 'np1' } }),
    ).toEqual([{ path: '/project/node_presets/np1', value: undefined }]);
    expect(expandProjectNodePresetCommand(doc, { kind: 'graph', args: {} })).toBeNull();
  });

  it('serves a layout and decodable telemetry frames for the running clips', () => {
    const doc = {
      ...docWith(demoGraphs()),
      mixer: {
        tracks: {
          t1: { fixed_clip: { clip: 'c1', graph: 'g2' }, clip_slots: [], inserts: [{ id: 'i1', graph: 'g2' }] },
        },
      },
    };
    const layout = telemetryLayout(doc, 3);
    expect(layout.instances).toEqual([
      {
        idx: 0,
        owner: { Clip: { track: 't1', clip: 'c1', voice: 0 } },
        graph: 'g2',
        nodes: ['n1', 'n2', 'n3', 'n4'],
        kernels: [],
      },
      { idx: 1, owner: { Insert: { insert: 'i1' } }, graph: 'g2', nodes: ['n1', 'n2', 'n3', 'n4'], kernels: [] },
    ]);
    const msg = decodeTelemetryFrames(telemetryFramesPayload(layout, { nodes: true, instances: [1], max_nodes: 2 }, 5));
    if (isTelemetryError(msg)) throw new Error(msg.error);
    expect(msg.records[0]?.epoch).toBe(3);
    expect(msg.records[0]?.nodes).toHaveLength(2);
    expect(msg.records[0]?.nodes.every((n) => n.instance === 1)).toBe(true);
    expect(msg.records[0]?.other_nodes_ns).toBeGreaterThan(0);
  });
});
