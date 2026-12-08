import { describe, expect, it } from 'vitest';

import { angleDelta, fromWheel, pointerAngle, toWheel } from '@/design';
import { NODE_DESCRIPTORS } from '@/gen/nodes';
import {
  builtinCatalogue,
  type GraphDoc,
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
import { materializeEdits } from '../inspector/EdgeInspector';
import { entityNames, fixCommands, nameEntities, worstSeverity } from './diagnosticLook';
import { graphOpAt, withMapEntry } from './editAccess';
import { exposedKeyError, suggestKey } from './ExposeParamDialog';
import { filterPlaces } from './GraphPicker';
import { wirePath } from './GhostNode';
import { type GraphPlace } from './graphNavigation';
import { creationEdits, prefsFrecency } from './NodePalette';
import { createNodePresetLibrary, NODE_PRESETS_PREF, parseNodePresets } from './nodePresets';
import { presetJson } from './PresetBar';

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

  it('records frecency in the prefs', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    const f = prefsFrecency(prefs, () => 1000);
    expect(f.score('lux.gen.plasma@1')).toBe(0);
    f.note('lux.gen.plasma@1');
    expect(f.score('lux.gen.plasma@1')).toBeGreaterThan(0);
  });
});

describe('creation and materialize edits', () => {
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
});

describe('graph ops on inline targets (X1)', () => {
  it('sends native ops at the root and set_subgraph rewrites inside an inline host', () => {
    const g = wired();
    const op = { op: 'delete_preset', graph: 'g2', preset: 'p1' } as const;
    expect(graphOpAt({ root: 'g2', chain: [] }, g, op, (x) => x)).toEqual({ kind: 'graph', args: op });
    expect(graphOpAt({ root: 'g2', chain: ['missing'] }, g, op, (x) => x)).toBeNull();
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

describe('node preset library', () => {
  it('saves, lists (stable snapshots) and removes presets per node type', () => {
    const prefs = new Prefs(memoryPrefsBackend());
    const lib = createNodePresetLibrary(prefs, mint);
    const saved = lib.save({ name: '  Bright  ', ty: 't', values: { level: 2 } });
    lib.save({ name: 'Another', ty: 't', values: {} });
    expect(saved.name).toBe('Bright');
    const list = lib.list('t');
    expect(list.map((e) => e.name)).toEqual(['Another', 'Bright']);
    expect(lib.list('t')).toBe(list);
    lib.remove(saved.id);
    expect(lib.list('t').map((e) => e.name)).toEqual(['Another']);
    expect(prefs.get(NODE_PRESETS_PREF, parseNodePresets, [])).toHaveLength(1);
    expect(parseNodePresets([{ id: 1 }, { id: 'a', name: 'n', ty: 't', values: {} }])).toHaveLength(1);
    expect(parseNodePresets('junk')).toBeUndefined();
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
