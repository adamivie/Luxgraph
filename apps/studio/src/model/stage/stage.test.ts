import { describe, expect, it } from 'vitest';

import { PROP_MODEL_TYPES, type StageDoc } from './doc';
import { stageCommand, stageSet } from './commands';
import { defaultModel, MODEL_FIELDS, modelExtent, modelFields, modelNodeCount, modelStrings } from './models';
import { classifyStagePath } from './paths';
import { effectiveEmitterOrder, orderedCanvases, propsTree, readStage, summarizeProp, tagIndex } from './read';
import { formatF32, isDynamicSelection, parseSelectionExpr, propsExpr, renderSelection } from './selection';

const stageJson = {
  props: {
    b: { id: 'b', name: 'Roof', model: { type: 'Line', nodes: 100 }, tags: ['roof', 'front'] },
    a: { id: 'a', name: 'Tree *1', model: { type: 'Tree' }, parent: 'asm', tags: ['front'] },
    c: { id: 'c', name: 'Mega', model: { type: 'Matrix', layout: { strings: 4, nodes_per_string: 25 } } },
  },
  emitter_order: [{ Prop: 'c' }, { Prop: 'gone' }, { Prop: 'c' }, { Prop: 'a' }],
  assemblies: { asm: { id: 'asm', name: 'Yard' } },
  groups: { g: { id: 'g', name: 'Front', members: [{ kind: 'emitter', id: { Prop: 'a' } }], tags: ['front'] } },
  subprops: { s: { id: 's', prop: 'c', name: 'Left', nodes: { kind: 'strings', strings: [0] } } },
  controllers: { k: { id: 'k', name: 'F16', transport: 'Virtual', ports: [{ index: 1, runs: [] }] } },
  canvases: { cv2: { id: 'cv2', name: 'Two' }, cv1: { id: 'cv1', name: 'One' } },
  canvas_order: ['cv1'],
  selections: { sel: { id: 'sel', name: 'Saved one', expr: 'All' } },
};

function doc(): StageDoc {
  return readStage(stageJson).doc;
}

describe('commands', () => {
  it('wraps stage commands and sets', () => {
    expect(stageCommand({ op: 'remove_prop', prop: 'p' })).toEqual({
      kind: 'stage',
      args: { op: 'remove_prop', prop: 'p' },
    });
    expect(stageSet('/stage/props/p/name', 'x')).toEqual({
      kind: 'set',
      args: { path: '/stage/props/p/name', value: 'x' },
    });
    expect(() => stageSet('/patch/x', 1)).toThrow(RangeError);
  });
});

describe('classifyStagePath (mirrors lux-commands schema::classify)', () => {
  it.each([
    ['/stage/props/p/transform/translation/0', 'geometry'],
    ['/stage/props/p/lights_per_node', 'geometry'],
    ['/stage/props/p/model/length_m', 'geometry'],
    ['/stage/props/p/model/pitch_m', 'geometry'],
    ['/stage/props/p/model/nodes', 'topology'],
    ['/stage/props/p/hidden_nodes', 'topology'],
    ['/stage/props/p', 'topology'],
    ['/stage/props/p/name', 'membership'],
    ['/stage/props/p/tags', 'membership'],
    ['/stage/props/p/notes', 'none'],
    ['/stage/groups/g/members', 'membership'],
    ['/stage/groups/g/name', 'none'],
    ['/stage/assemblies/a/transform', 'geometry'],
    ['/stage/assemblies/a/locked', 'none'],
    ['/stage/canvases/c/projection', 'canvases'],
    ['/stage/canvases/c/name', 'none'],
    ['/stage/canvas_order', 'canvases'],
    ['/stage/settings/max_pixels', 'topology'],
    ['/stage/emitter_order', 'topology'],
    ['/stage/scenery/s/opacity', 'none'],
    ['/stage/views/v', 'none'],
    ['/mixer/x', 'none'],
  ] as const)('%s → %s', (path, cls) => {
    expect(classifyStagePath(path)).toBe(cls);
  });
});

describe('models', () => {
  it('has a default and fields for every model type', () => {
    for (const t of PROP_MODEL_TYPES) {
      const m = defaultModel(t);
      expect(m.type).toBe(t);
      expect(modelFields(t).length + (t === 'Mesh' ? 1 : 0)).toBeGreaterThan(0);
      expect(modelStrings(m)).toBeGreaterThanOrEqual(1);
      expect(modelExtent(m).every(Number.isFinite)).toBe(true);
    }
    expect(MODEL_FIELDS.Wreath).toEqual([]);
    expect(modelFields('Wreath')).toBe(MODEL_FIELDS.Circle);
  });
  it('counts nodes like lux-stage', () => {
    expect(modelNodeCount(defaultModel('Line'))).toBe(50);
    expect(modelNodeCount(defaultModel('Matrix'))).toBe(800);
    expect(modelNodeCount(defaultModel('Cube'))).toBe(512);
    expect(modelNodeCount(defaultModel('Mesh'))).toBeNull();
  });

  it('counts pitch-assigned polyline nodes per lit segment like lux-stage (round, at least 1)', () => {
    const v = (p: [number, number, number], break_after = false) => ({
      p,
      handle_in: null,
      handle_out: null,
      break_after,
    });
    const poly = (vertices: ReturnType<typeof v>[], pitch_m: number) => ({
      ...(defaultModel('Polyline') as Extract<ReturnType<typeof defaultModel>, { type: 'Polyline' }>),
      vertices,
      node_assignment: { Pitch: { pitch_m } },
    });
    // Two segments of 2.9 m and 2.92 m at 3.3 cm: 88 + 88 nodes, not floor(5.82 / 0.033) + 1 = 177.
    expect(modelNodeCount(poly([v([0, 0, 0]), v([2.9, 0, 0]), v([2.9, 2.92, 0])], 0.033))).toBe(176);
    // A broken segment carries no nodes; a segment shorter than the pitch still gets one.
    expect(modelNodeCount(poly([v([0, 0, 0]), v([1, 0, 0], true), v([5, 0, 0]), v([5.01, 0, 0])], 0.1))).toBe(11);
    // A curved segment is measured along the curve (quarter circle of radius 1 ≈ 1.5708 m).
    const k = 0.5523;
    const curve = poly([v([1, 0, 0]), v([0, 1, 0])], 0.01);
    const curved = {
      ...curve,
      vertices: [
        { ...v([1, 0, 0]), handle_out: [1, k, 0] as [number, number, number] },
        { ...v([0, 1, 0]), handle_in: [k, 1, 0] as [number, number, number] },
      ],
    };
    expect(modelNodeCount(curved)).toBe(157);
  });
});

describe('readStage', () => {
  it('applies serde defaults and keeps valid entries', () => {
    const r = readStage(stageJson);
    const tree = r.doc.props['a'];
    expect(tree?.model.type).toBe('Tree');
    expect(tree?.transform.scale).toEqual([1, 1, 1]);
    expect(tree?.enabled).toBe(true);
    expect(r.doc.settings.max_pixels).toBe(2_000_000);
    expect(r.doc.controllers['k']?.ports[0]?.kind).toBe('Pixel');
    expect(r.issues).toEqual([]);
  });
  it('drops invalid entries with issues and never throws', () => {
    const r = readStage({
      props: { x: { name: 'X', model: { type: 'Nope' } }, y: 3, z: { name: 'Z', model: { type: 'Line', nodes: -1 } } },
    });
    expect(Object.keys(r.doc.props)).toEqual(['z']);
    expect(r.doc.props['z']?.model).toMatchObject({ nodes: 50 });
    expect(r.issues.map((i) => i.path)).toEqual([
      '/stage/props/x/model',
      '/stage/props/y',
      '/stage/props/z/model/nodes',
    ]);
    expect(readStage(undefined).doc.props).toEqual({});
    expect(readStage('bad').issues).toHaveLength(1);
  });
  it('memoises per identity', () => {
    expect(readStage(stageJson)).toBe(readStage(stageJson));
    const next = { ...stageJson, assemblies: {} };
    expect(readStage(next).doc.props['a']).toBe(readStage(stageJson).doc.props['a']);
  });
});

describe('derived views', () => {
  it('orders emitters: listed (dedup, existing) then unlisted by id', () => {
    expect(effectiveEmitterOrder(doc())).toEqual([{ Prop: 'c' }, { Prop: 'a' }, { Prop: 'b' }]);
  });
  it('builds the props tree', () => {
    const t = propsTree(doc());
    expect(t.map((n) => (n.kind === 'assembly' ? n.assembly.id : n.prop.id))).toEqual(['asm', 'c', 'b']);
    const asm = t[0];
    expect(asm?.kind === 'assembly' ? asm.children.map((c) => c.kind) : []).toEqual(['prop']);
  });
  it('summarises and indexes tags', () => {
    const p = doc().props['c'];
    expect(p && summarizeProp(p)).toMatchObject({ nodes: 100, strings: 4, model: 'Matrix' });
    expect([...tagIndex(doc())]).toEqual([
      ['front', 3],
      ['roof', 1],
    ]);
    expect(orderedCanvases(doc()).map((c) => c.id)).toEqual(['cv1', 'cv2']);
  });
});

describe('selection', () => {
  it('renders canonical text like lux-stage render_selection', () => {
    const d = doc();
    const expr = parseSelectionExpr({
      Diff: [
        {
          Or: [{ Tag: 'front' }, { Emitter: { Prop: 'a' } }, { And: [{ ModelType: 'Line' }, { Not: { Group: 'g' } }] }],
        },
        { Or: [{ SubProp: ['c', 's'] }, { ControllerPort: ['k', 2] }] },
      ],
    });
    expect(expr).not.toBeNull();
    if (expr === null) return;
    expect(renderSelection(expr, d)).toBe(
      '(tag:front | prop:"Tree \\*1" | model:Line & !group:"Front") - (sub:"Mega/Left" | port:"F16"/2)',
    );
    expect(renderSelection({ Emitter: { Prop: 'zz' } }, d)).toBe('prop:"<missing zz>"');
    expect(renderSelection({ Or: [] }, d)).toBe('(none)');
    expect(renderSelection({ And: [] }, d)).toBe('(all)');
    expect(renderSelection({ Slice: { emitter: { Prop: 'b' }, start: 2, end: 9 } }, d)).toBe('prop:"Roof"[2..9]');
    expect(renderSelection({ Region: { min: [0.1, -1, 0], max: [2.5, 3, 1e-7] } }, d)).toBe(
      'region(0.1, -1, 0, 2.5, 3, 0.0000001)',
    );
    expect(renderSelection({ Not: { Or: [{ Saved: 'sel' }, 'All'] } }, d)).toBe('!(saved:"Saved one" | all)');
  });
  it('parses, builds and classifies', () => {
    expect(parseSelectionExpr({ Bogus: 1 })).toBeNull();
    expect(parseSelectionExpr({ Or: [{ Tag: 1 }] })).toBeNull();
    expect(propsExpr([])).toBe('None');
    expect(propsExpr(['a'])).toEqual({ Emitter: { Prop: 'a' } });
    expect(isDynamicSelection({ Or: [{ Emitter: { Prop: 'a' } }, { NameGlob: 'x*' }] })).toBe(true);
    expect(isDynamicSelection(propsExpr(['a', 'b']))).toBe(false);
    expect(formatF32(1e21)).toBe('1000000000000000000000');
    expect(formatF32(0.3)).toBe('0.3');
  });
});
