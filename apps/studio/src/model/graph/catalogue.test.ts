import { describe, expect, it } from 'vitest';

import { NODE_DESCRIPTORS } from '@/gen/nodes';

import { builtinCatalogue, parseDescriptor, withUserTypes } from './catalogue';

const SHADER_TY = `user.shader:${'a'.repeat(64)}`;

/** A user shader descriptor as `graph.node_types` serves it. */
function shaderDescriptor(extra: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    ty: SHADER_TY,
    category: 'Filter',
    label: 'My shader',
    doc: '',
    deterministic: true,
    backends: ['gpu', 'cpu'],
    inputs: [{ key: 'in', label: 'In', type: { Exact: { Field: 'Color' } }, required: true }],
    outputs: [{ key: 'out', label: 'Out', type: { Exact: { Field: 'Color' } }, required: false }],
    params: [
      {
        key: 'gain',
        label: 'Gain',
        modulatable: true,
        doc: '',
        spec: { kind: 'float', default: 0.5, min: 0, max: 2, unit: 'None' },
        ui: { curve: 'log' },
      },
    ],
    ...extra,
  };
}

describe('withUserTypes (graph.node_types result)', () => {
  it('skips the built-in descriptors the engine lists and adds the user types', () => {
    const base = builtinCatalogue();
    const { catalogue, rejected } = withUserTypes(base, [...NODE_DESCRIPTORS, shaderDescriptor()]);
    expect(rejected).toEqual([]);
    expect(catalogue.all).toHaveLength(base.all.length + 1);
    const d = catalogue.get(SHADER_TY);
    expect(d?.backends).toEqual(['gpu', 'cpu']);
    expect(d?.params[0]?.ui.curve).toBe('log');
  });

  it('returns the base catalogue unchanged when only built-ins are listed', () => {
    const base = builtinCatalogue();
    expect(withUserTypes(base, NODE_DESCRIPTORS).catalogue).toBe(base);
  });

  it('rejects invalid entries by type ref or index', () => {
    const { rejected } = withUserTypes(builtinCatalogue(), [{ ty: 'user.shader:bad' }, 42]);
    expect(rejected).toEqual(['user.shader:bad', '#1']);
  });
});

describe('parseDescriptor', () => {
  it('defaults a missing ui curve to linear and missing backends to CPU', () => {
    const json = shaderDescriptor();
    delete json['backends'];
    const params = json['params'] as Record<string, unknown>[];
    delete params[0]?.['ui'];
    const d = parseDescriptor(json);
    expect(d?.backends).toEqual(['cpu']);
    expect(d?.params[0]?.ui.curve).toBe('linear');
  });

  it('round-trips every generated built-in descriptor', () => {
    for (const d of NODE_DESCRIPTORS) expect(parseDescriptor(d)).toEqual(d);
  });
});
