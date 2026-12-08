import { describe, expect, it } from 'vitest';

import { NODE_DESCRIPTORS } from '@/gen/nodes';
import { PLAN } from '@/gen/compat';

import {
  ALL_PORT_TYPES,
  admittedTypes,
  chainGlyph,
  classifyDrop,
  EXPLICIT_CONVERTERS,
  indexResolvedTypes,
  isImageType,
  isLossyChain,
  paramPortType,
  parsePortType,
  parsePortTypeSpec,
  planOf,
  portLook,
  specDefault,
  type PortType,
} from './types';

/** `PortType` JSON as serde writes it (`"Frame"`, `{"Field": "Color"}`). */
function portTypeJson(t: PortType): unknown {
  const m = /^(Field|PixelSignal)<(\w+)>$/.exec(t);
  return m === null ? t : { [m[1] ?? '']: m[2] };
}

describe('port type parsing', () => {
  it('parses every PortType name and rejects unknown ones', () => {
    for (const t of ALL_PORT_TYPES) expect(parsePortType(portTypeJson(t))).toBe(t);
    expect(ALL_PORT_TYPES).toHaveLength(21);
    expect(parsePortType('Field')).toBeNull();
    expect(parsePortType({ Field: 'Vec4' })).toBeNull();
    expect(parsePortType({ Frame: 'Color' })).toBeNull();
    expect(parsePortType(3)).toBeNull();
  });

  it('parses every spec form used by the catalogue', () => {
    expect(parsePortTypeSpec({ Exact: { Field: 'Color' } })).toEqual({ kind: 'exact', type: 'Field<Color>' });
    expect(parsePortTypeSpec({ Var: { id: 0, class: 'Spatial' } })).toEqual({ kind: 'var', id: 0, class: 'Spatial' });
    expect(parsePortTypeSpec({ Lifted: { id: 1, elem_class: 'Elem' } })).toEqual({
      kind: 'lifted',
      id: 1,
      elemClass: 'Elem',
    });
    expect(parsePortTypeSpec('Scalar')).toEqual({ kind: 'exact', type: 'Scalar' });
    expect(parsePortTypeSpec({ Var: { id: 0, class: 'Nope' } })).toBeNull();
    for (const d of NODE_DESCRIPTORS)
      for (const p of [...d.inputs, ...d.outputs]) expect(parsePortTypeSpec(p.type), `${d.ty} ${p.key}`).not.toBeNull();
  });

  it('expands classes like lux_graph class_contains', () => {
    expect(admittedTypes({ kind: 'var', id: 0, class: 'Spatial' })).toEqual([
      'Frame',
      'Texture',
      'Field<Color>',
      'PixelSignal<Color>',
    ]);
    expect(admittedTypes({ kind: 'var', id: 0, class: 'Any' })).toEqual(ALL_PORT_TYPES);
    const lifted = admittedTypes({ kind: 'lifted', id: 0, elemClass: 'Elem' });
    expect(lifted).toEqual(expect.arrayContaining(['Scalar', 'Color', 'Field<Vec3>', 'PixelSignal<Scalar>', 'Frame']));
    expect(lifted).not.toContain('Texture');
    expect(specDefault({ kind: 'var', id: 0, class: 'Pointwise' })).toBe('Field<Color>');
    expect(specDefault({ kind: 'lifted', id: 0, elemClass: 'Elem' })).toBe('Scalar');
  });

  it('gives wireable params their port type', () => {
    expect(paramPortType({ kind: 'float' })).toBe('Scalar');
    expect(paramPortType({ kind: 'color' })).toBe('Color');
    expect(paramPortType({ kind: 'vec', n: 3 })).toBe('Vec3');
    expect(paramPortType({ kind: 'text' })).toBeNull();
  });
});

describe('port looks', () => {
  it('pairs every type with a colour, a shape and a spoken name (never colour alone)', () => {
    for (const t of ALL_PORT_TYPES) {
      const l = portLook(t);
      expect(l.shape).toBeTruthy();
      expect(l.spoken).toBeTruthy();
    }
    expect(portLook('Field<Color>')).toMatchObject({ color: 'Field', shape: 'circle-dot', suffix: '·C' });
    expect(portLook('Frame').wire).toBe('thick');
    expect(portLook('Selection').wire).toBe('thin-dotted');
    expect(portLook(null).spoken).toBe('unresolved type');
  });
});

describe('classifyDrop', () => {
  it('matches the generated plan for every concrete pair', () => {
    for (const from of ALL_PORT_TYPES) {
      for (const to of ALL_PORT_TYPES) {
        const plan = PLAN[from][to];
        const drop = classifyDrop(from, to);
        if (plan?.ok === true) {
          // auto ⇔ a non-empty chain.
          expect(drop.kind === 'auto', `${from}→${to}`).toBe(plan.chain.length > 0);
          if (plan.chain.length === 0) expect(drop.kind).toBe(plan.promote ? 'promote' : 'exact');
        } else {
          const explicit = EXPLICIT_CONVERTERS.some((c) => c.from === from && c.to === to);
          expect(drop.kind, `${from}→${to}`).toBe(explicit ? 'explicit' : 'none');
        }
      }
    }
  });

  it('classifies the 07 §27.6 test 2 wire: Field<Color> → Frame rasterizes', () => {
    const d = classifyDrop('Field<Color>', 'Frame');
    expect(d).toEqual({ kind: 'auto', chain: ['Rasterize'], promote: false });
    if (d.kind === 'auto') expect(chainGlyph(d.chain)).toBe('▦');
  });

  it('offers registered explicit converters and refuses the rest with the engine code', () => {
    expect(classifyDrop('Vec3', 'Scalar')).toMatchObject({ kind: 'explicit', nodeType: 'lux.ctl.vec_split@1' });
    expect(classifyDrop('Frame', 'Scalar')).toMatchObject({ kind: 'none', code: 'E0301' });
    expect(classifyDrop('Frame', 'Texture')).toMatchObject({ kind: 'none', code: 'E0202' });
    expect(planOf('Trigger', 'Frame')).toMatchObject({ ok: false, code: 'E0201' });
  });

  it('takes the best class among the types a polymorphic port admits', () => {
    expect(classifyDrop('Frame', { kind: 'var', id: 0, class: 'Spatial' }).kind).toBe('exact');
    expect(classifyDrop({ kind: 'var', id: 0, class: 'Pointwise' }, 'Frame').kind).toBe('exact');
    expect(classifyDrop('Trigger', { kind: 'var', id: 0, class: 'Spatial' }).kind).toBe('none');
  });

  it('flags lossy chains and image types', () => {
    expect(isLossyChain(['Gray'])).toBe(true);
    expect(isLossyChain(['Rasterize'])).toBe(false);
    expect(isImageType('PixelSignal<Scalar>')).toBe(true);
    expect(isImageType('Texture')).toBe(false);
  });
});

describe('indexResolvedTypes', () => {
  it('indexes graph.types ports by node, direction and port', () => {
    const t = indexResolvedTypes({
      epoch: 7,
      ports: [
        { node: 'A', port: 'out', dir: 'out', resolved: { Field: 'Color' }, rate: 'render', latency: 0 },
        { node: 'B', port: 'level', dir: 'in', resolved: 'Scalar', rate: 'control', latency: 1 },
        { node: 'C', port: 'x', dir: 'sideways', resolved: 'Scalar' },
        'junk',
      ],
    });
    expect(t.epoch).toBe(7);
    expect(t.get('A', 'out', 'out')).toEqual({ type: 'Field<Color>', rate: 'render', latency: 0 });
    expect(t.get('B', 'in', 'level')?.latency).toBe(1);
    expect(t.get('C', 'in', 'x')).toBeUndefined();
  });
});
