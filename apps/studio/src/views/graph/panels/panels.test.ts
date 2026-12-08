import { describe, expect, it } from 'vitest';

import { angleDelta, fromWheel, pointerAngle, toWheel } from '@/design';
import { NODE_DESCRIPTORS } from '@/gen/nodes';
import {
  builtinCatalogue,
  type GraphDoc,
  type Json,
  type NodePresetDoc,
  NO_FRECENCY,
  normalizeValue,
  PARAM_WIDGET_KINDS,
  readGraphJson,
  searchNodes,
  widgetKind,
} from '@/model';
import { memoryPrefsBackend, Prefs } from '@/shell';

import { demoGraphs } from '../../../../tests/mock-engine/mockGraph';
import {
  graphDiagnostics,
  graphTypes,
  largeDemoGraph,
  NODE_TAP_SLOTS,
  tapSlotsFull,
} from '../../../../tests/mock-engine/mockGraphApi';
import {
  materializedPositions,
  materializeEdits,
  materializePlan,
  NOTHING_TO_MATERIALIZE,
} from '../inspector/materialize';
import { entityNames, fixCommands, nameEntities, worstSeverity } from './diagnosticLook';
import { graphOpAt, withMapEntry } from './editAccess';
import { exposedKeyError, suggestKey } from './ExposeParamDialog';
import { filterPlaces } from './GraphPicker';
import { wirePath } from './GhostNode';
import { type GraphPlace } from './graphNavigation';
import { creationEdits, paletteWireFrom, prefsFrecency } from './NodePalette';
import {
  legacyPresetSource,
  migrationPlan,
  NODE_PRESETS_PREF,
  parseNodePresets,
  presetNameError,
  projectIdOf,
} from './nodePresets';
import { presetJson } from './PresetBar';

const g2Raw = (): Record<string, Json> => demoGraphs()['g2'] as Record<string, Json>;
const nodesOf = (g: Record<string, Json>): Record<string, Json> => g['nodes'] as Record<string, Json>;

const wired = (): GraphDoc => {
  const r = readGraphJson(demoGraphs()['g2'], '/graphs/g2');
  if (r === null) throw new Error('g2 does not read');
  return r.graph;
};

let seq = 0;
const mint = (): string => `id${String((seq += 1))}`;

describe('param widgets (07 §8.7)', () => {
  it('maps every generated param spec to a known widget and clamps values to the spec', () => {
    for (const d of NODE_DESCRIPTORS) {
      for (const p of d.params) {
        expect(PARAM_WIDGET_KINDS).toContain(widgetKind(p.spec));
        if (p.spec.kind === 'float') {
          expect(normalizeValue(p.spec, p.spec.max + 1)).toBe(p.spec.max);
          expect(normalizeValue(p.spec, p.spec.min - 1)).toBe(p.spec.min);
          expect(normalizeValue(p.spec, Number.NaN)).toBeNull();
        }
      }
    }
  });
});

describe('node search (07 §8.2)', () => {
  it('finds nodes by text and ranks compatible inputs for a dragged Field<Color> wire', () => {
    const cat = builtinCatalogue();
    const hits = searchNodes(cat, { text: 'hue', context: 'Content' }, { frecency: NO_FRECENCY, libraries: [] });
    expect(hits.some((h) => h.hit.kind === 'node' && h.hit.ty === 'lux.fx.hue_shift@1')).toBe(true);
    const wire = searchNodes(
      cat,
      { text: '', context: 'Content', fromPort: { type: { kind: 'exact', type: 'Field<Color>' }, direction: 'out' } },
      { frecency: NO_FRECENCY, libraries: [] },
    );
    expect(wire.length).toBeGreaterThan(0);
    expect(wire.every((h) => h.drop?.kind !== 'none')).toBe(true);
  });

  it('wires from the selected port inside an inline subgraph too, by the declared port type (M1c-C1 X1)', () => {
    const cat = builtinCatalogue();
    const graph = { nodes: new Map([['chase', { ty: 'lux.gen.chase@1' }]]) };
    const from = { node: 'chase', port: { dir: 'out' as const, key: 'out' } };
    // The engine's resolved types index the document root; inside a subgraph they are not used.
    const rootTypes = {
      epoch: 1,
      get: () => ({ type: { kind: 'exact', type: 'Field<Color>' }, rate: 'render' as const, latency: 0 }),
    } as unknown as Parameters<typeof paletteWireFrom>[4];
    const inside = paletteWireFrom({ root: 'G', chain: ['H'] }, from, graph, cat, rootTypes);
    expect(inside?.direction).toBe('out');
    expect(inside).toEqual(paletteWireFrom({ root: 'G', chain: ['H'] }, from, graph, cat, null));
    expect(paletteWireFrom({ root: 'G', chain: [] }, from, graph, cat, rootTypes)?.type).toEqual({
      kind: 'exact',
      type: { kind: 'exact', type: 'Field<Color>' },
    });
    expect(paletteWireFrom({ root: 'G', chain: ['H'] }, null, graph, cat, null)).toBeUndefined();
  });

  it('records frecency in the prefs', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    const f = prefsFrecency(prefs, () => 1000);
    expect(f.score('lux.gen.plasma@1')).toBe(0);
    f.note('lux.gen.plasma@1');
    expect(f.score('lux.gen.plasma@1')).toBeGreaterThan(0);
  });
});

describe('creation and materialize edits', () => {
  it('lays materialized converters out without covering their ends (as the engine does)', () => {
    expect(materializedPositions([0, 0], [900, 90], 2)).toEqual([
      [300, 30],
      [600, 60],
    ]);
    // Adjacent cards: a row under the wire, below both ends.
    expect(materializedPositions([320, 520], [560, 500], 1)).toEqual([[440, 840]]);
    const two = materializedPositions([560, 0], [320, 0], 2);
    expect(Math.abs((two[1]?.[0] ?? 0) - (two[0]?.[0] ?? 0))).toBe(240);
    expect(materializedPositions([0, 0], [1, 1], 0)).toEqual([]);
  });

  it('adds a node and wires it from the dragged port', () => {
    const cat = builtinCatalogue();
    const r = creationEdits({
      hit: {
        hit: { kind: 'node', ty: 'lux.fx.brightness@1' },
        score: 1,
        drop: { kind: 'exact' },
        portKey: 'in',
        highlights: [],
      },
      catalogue: cat,
      at: [100, 50],
      fromPort: { node: 'n3', port: { dir: 'out', key: 'out' } },
      wire: true,
      mint,
    });
    expect(r?.ty).toBe('lux.fx.brightness@1');
    expect(r?.edits.map((e) => e.kind)).toEqual(['add_node', 'connect']);
    const noWire = creationEdits({
      hit: { hit: { kind: 'node', ty: 'lux.fx.brightness@1' }, score: 1, highlights: [] },
      catalogue: cat,
      at: [0, 0],
      fromPort: null,
      wire: true,
      mint,
    });
    expect(noWire?.edits.map((e) => e.kind)).toEqual(['add_node']);
  });

  it('materializes an auto converter chain as add_node + connects with fresh ids', () => {
    const g = wired();
    const edge = g.edges.get('e1');
    if (edge === undefined) throw new Error('no e1');
    const edits = materializeEdits(g, builtinCatalogue(), edge, ['Rasterize'], mint);
    expect(edits?.map((e) => e.kind)).toEqual(['disconnect', 'add_node', 'connect', 'connect']);
  });

  it('chooses materialize_converter with graph.materialize.v1, the B2 edits without (M1c-C1 X2)', () => {
    const g = wired();
    const edge = g.edges.get('e1');
    if (edge === undefined) throw new Error('no e1');
    const base = { graph: g, catalogue: builtinCatalogue(), edge, chain: ['Rasterize'] as const, mint };
    // The engine materializes only the nodes its compiler inserts: a frame input rasterizes
    // a colour field itself, so a Rasterize-only wire has nothing to materialize.
    expect(materializePlan({ ...base, native: true, target: { root: 'g2', chain: [] } })).toEqual({
      kind: 'unavailable',
      reason: NOTHING_TO_MATERIALIZE,
    });
    expect(
      materializePlan({ ...base, chain: ['FieldToTex'], native: true, target: { root: 'g2', chain: [] } }),
    ).toEqual({
      kind: 'native',
      op: { op: 'materialize_converter', graph: 'g2', edge: 'e1' },
    });
    const old = materializePlan({ ...base, native: false, target: { root: 'g2', chain: [] } });
    expect(old.kind === 'edits' ? old.edits.map((e) => e.kind) : old.kind).toEqual([
      'disconnect',
      'add_node',
      'connect',
      'connect',
    ]);
    expect(materializePlan({ ...base, chain: [], native: false, target: { root: 'g2', chain: [] } }).kind).toBe(
      'unavailable',
    );
  });
});

describe('graph ops on inline targets (X1)', () => {
  it('sends native ops at the root and set_subgraph rewrites inside an inline host', () => {
    const g = wired();
    const op = { op: 'delete_preset', graph: 'g2', preset: 'p1' } as const;
    expect(graphOpAt({ root: 'g2', chain: [] }, g, op, (x) => x)).toEqual({ kind: 'graph', args: op });
    expect(graphOpAt({ root: 'g2', chain: ['missing'] }, g, op, (x) => x)).toBeNull();
  });

  it('addresses an inline subgraph with `at` under graph.at.v1 (M1c-C1 X1)', () => {
    const inner = {
      ...g2Raw(),
      nodes: { ...nodesOf(g2Raw()), H: { id: 'H', ty: 'lux.struct.subgraph@1', subgraph: { Inline: g2Raw() } } },
    };
    const doc = readGraphJson(inner, '/graphs/g2')?.graph;
    if (doc === undefined) throw new Error('fixture');
    const op = { op: 'delete_preset', graph: 'g2', preset: 'p1' } as const;
    expect(graphOpAt({ root: 'g2', chain: ['H'] }, doc, op, (x) => x, true)).toEqual({
      kind: 'graph',
      args: { ...op, at: ['H'] },
    });
    const rewrite = graphOpAt({ root: 'g2', chain: ['H'] }, doc, op, (x) => x, false);
    expect((rewrite?.args as { op: string }).op).toBe('set_subgraph');
  });

  it('replaces and removes map entries', () => {
    const raw = { exposed: { a: 1, b: 2 } };
    expect(withMapEntry(raw, 'exposed', 'a', null)).toEqual({ exposed: { b: 2 } });
    expect(withMapEntry(raw, 'exposed', 'c', 3)).toEqual({ exposed: { a: 1, b: 2, c: 3 } });
  });
});

describe('exposed keys, presets, places', () => {
  it('validates and suggests exposed keys', () => {
    const existing = [{ key: 'hue_shift', label: 'Hue', targets: [], default: null, group: null }];
    expect(exposedKeyError('', existing)).not.toBeNull();
    expect(exposedKeyError('Bad Key', existing)).not.toBeNull();
    expect(exposedKeyError('hue_shift', existing)).toMatch(/already/);
    expect(exposedKeyError('speed', existing)).toBeNull();
    expect(suggestKey('Hue Shift', existing)).toBe('hue_shift_2');
    expect(suggestKey('!!!', [])).toBe('param');
  });

  it('writes preset JSON in the engine wire shape', () => {
    const json = presetJson({
      id: 'p1',
      name: 'Warm',
      scope: { kind: 'exposed' },
      values: [{ addr: { kind: 'exposed', key: 'hue' }, value: 0.2 }],
      color: [255, 128, 0],
    });
    expect(json).toEqual({
      id: 'p1',
      name: 'Warm',
      scope: 'Exposed',
      values: [{ addr: { Exposed: 'hue' }, value: 0.2 }],
      color: [255, 128, 0],
    });
  });

  it('filters graph places by every word, in group order', () => {
    const place = (graph: string, name: string, group: GraphPlace['group'], where = ''): GraphPlace => ({
      graph,
      name,
      kind: 'Content',
      group,
      where,
      request: { graph, instance: { kind: 'auto' } },
    });
    const places = [
      place('a', 'Plasma', 'unused'),
      place('b', 'Plasma wash', 'tracks', 'Wash'),
      place('c', 'Glow', 'inserts'),
    ];
    expect(filterPlaces(places, 'plasma').map((p) => p.graph)).toEqual(['b', 'a']);
    expect(filterPlaces(places, 'plasma wash').map((p) => p.graph)).toEqual(['b']);
  });
});

describe('node preset library (M1c-C1 X4)', () => {
  const preset = (id: string, name: string, values: Record<string, Json | null>, ty = 't'): NodePresetDoc => ({
    id,
    ty,
    name,
    tags: [],
    values,
  });

  it('lists the pre-C1 prefs library read-only, sorted, with stable snapshots', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    prefs.set(NODE_PRESETS_PREF, [
      { id: 'b', name: 'Bright', ty: 't', values: { level: 2 } },
      { id: 'a', name: 'Another', ty: 't', values: {} },
      { id: 1 },
    ]);
    const lib = legacyPresetSource(prefs);
    const list = lib.list('t');
    expect(list.map((e) => e.name)).toEqual(['Another', 'Bright']);
    expect(lib.list('t')).toBe(list);
    expect(parseNodePresets([{ id: 1 }, { id: 'a', name: 'n', ty: 't', values: {} }])).toHaveLength(1);
    expect(parseNodePresets('junk')).toBeUndefined();
  });

  it('plans the one-time import: fresh ids, skips equal presets already in the document', () => {
    const legacy = [
      preset('old1', 'Bright', { level: 2, tint: { r: 1, g: 0 } }),
      preset('old2', 'Dim', { level: 0.1 }),
      preset('old3', 'Dim', { level: 0.1 }),
      preset('old4', '   ', { level: 1 }),
    ];
    const doc = [preset('D1', 'Bright', { tint: { g: 0, r: 1 }, level: 2 })];
    const plan = migrationPlan(legacy, doc, mint);
    expect(plan.map((p) => p.name)).toEqual(['Dim']);
    expect(plan[0]?.id).not.toBe('old2');
    expect(migrationPlan(legacy, [...doc, ...plan], mint)).toEqual([]);
  });

  it('validates names as the engine does (1–256 UTF-8 bytes)', () => {
    expect(presetNameError('')).not.toBeNull();
    expect(presetNameError('ok')).toBeNull();
    expect(presetNameError('é'.repeat(128))).toBeNull();
    expect(presetNameError('é'.repeat(129))).toMatch(/258 bytes/);
  });

  it('reads the project id', () => {
    expect(projectIdOf({ project: { id: 'P' } })).toBe('P');
    expect(projectIdOf({})).toBeNull();
  });
});

describe('diagnostics helpers', () => {
  it('picks the worst severity and validates quick-fix commands', () => {
    const d = (severity: 'Error' | 'Warning' | 'Info') => ({
      diagnostic: { severity, code: 'X', message: 'm', target: null },
      fixes: [],
    });
    expect(worstSeverity([d('Info'), d('Error'), d('Warning')])).toBe('Error');
    expect(worstSeverity([])).toBeNull();
    expect(fixCommands({ label: 'f', commands: [{ kind: 'graph', args: {} }] })).toHaveLength(1);
    expect(fixCommands({ label: 'f', commands: [42] })).toBeNull();
    expect(fixCommands({ label: 'f', commands: [] })).toBeNull();
  });
});

describe('design widget maths', () => {
  it('wraps angle deltas and measures pointer angles clockwise from 12 o’clock', () => {
    expect(angleDelta(350, 10)).toBe(20);
    expect(angleDelta(10, 350)).toBe(-20);
    expect(pointerAngle(0, -1)).toBeCloseTo(0);
    expect(pointerAngle(1, 0)).toBeCloseTo(90);
  });

  it('round-trips HDR colours through the wheel without a brightness cap', () => {
    const value = [4, 2, 1, 0.5] as const;
    const { gain, lch } = toWheel(value);
    expect(gain).toBeGreaterThan(1);
    const back = fromWheel(lch, gain, value[3], 64);
    back.slice(0, 3).forEach((v, i) => {
      expect(v).toBeCloseTo(value[i] ?? 0, 2);
    });
    expect(back[3]).toBe(0.5);
  });

  it('draws ghost wires as cubic paths', () => {
    expect(wirePath([0, 0], [100, 0])).toBe('M 0 0 C 50 0 50 0 100 0');
  });
});

describe('mock graph API (panels)', () => {
  it('resolves port types through edges and reports unconnected required inputs', () => {
    const doc = { graphs: demoGraphs() };
    const types = graphTypes(doc, { graph: 'g2' }, 7) as {
      epoch: number;
      ports: { node: string; dir: string; resolved: unknown }[];
    };
    expect(types.epoch).toBe(7);
    const hueIn = types.ports.find((p) => p.node === 'n2' && p.dir === 'in');
    expect(hueIn?.resolved).toEqual({ Field: 'Color' });
    const diags = graphDiagnostics(doc, { graph: 'g2' }, 7) as {
      diagnostics: { diagnostic: { code: string; target: string } }[];
    };
    // n1 → n2 → n3 are wired; every required input is connected.
    expect(diags.diagnostics.every((d) => d.diagnostic.code === 'E0103')).toBe(true);
    expect(diags.diagnostics.some((d) => d.diagnostic.target.endsWith('/n2'))).toBe(false);
  });

  it('builds a 12-node graph and refuses a ninth tap', () => {
    const g = largeDemoGraph('g12', 12) as { nodes: Record<string, unknown> };
    expect(Object.keys(g.nodes)).toHaveLength(12);
    expect(tapSlotsFull(NODE_TAP_SLOTS - 1)).toBe(false);
    expect(tapSlotsFull(NODE_TAP_SLOTS)).toBe(true);
  });
});

describe('engine messages name entities', () => {
  const G = '01JFG000000000000000GR0001';
  const T = '01JFG000000000000000TR0001';
  const N = '01JFG000000000000000ND0003';
  const view = {
    graphs: { [G]: { name: 'Rainbow chase', nodes: { [N]: { label: 'Chase over rainbow' }, x: { label: null } } } },
    mixer: { tracks: { [T]: { name: 'Main' } } },
  };

  it('collects graph, node and track names', () => {
    const names = entityNames(view);
    expect(names.get(G)).toBe('Rainbow chase');
    expect(names.get(N)).toBe('Chase over rainbow');
    expect(names.get(T)).toBe('Main');
    expect(names.has('x')).toBe(false);
    expect(entityNames(null).size).toBe(0);
  });

  it('replaces known ids and keeps unknown ones', () => {
    const names = entityNames(view);
    expect(nameEntities(`graph ${G} (track ${T}) runs on the CPU`, names)).toBe(
      'graph “Rainbow chase” (track “Main”) runs on the CPU',
    );
    const unknown = '01JFG000000000000000GR0999';
    expect(nameEntities(`node ${unknown} of ${G}`, names)).toBe(`node ${unknown} of “Rainbow chase”`);
    expect(nameEntities('no ids here', names)).toBe('no ids here');
  });
});
