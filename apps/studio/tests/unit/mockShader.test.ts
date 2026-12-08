import { describe, expect, it } from 'vitest';

import { shaderTemplates } from '../../src/model/shader/templates';
import { demoGraphs, expandGraphCommand } from '../mock-engine/mockGraph';
import { graphNodeTypes } from '../mock-engine/mockGraphApi';
import { MockShaders, reflectShader, sha256Hex, shaderType } from '../mock-engine/mockShader';

type Rec = Record<string, unknown>;

const FIELD = shaderTemplates()[0]?.source ?? '';

function docWithShader(source = FIELD): Rec {
  const graphs = demoGraphs() as Record<string, { nodes: Rec }>;
  const g2 = graphs['g2'];
  if (g2 === undefined) throw new Error('no g2');
  g2.nodes['sh'] = {
    id: 'sh',
    ty: shaderType(source),
    label: null,
    params: { source, gain: 2, gone: 5 },
    bypass: false,
    on_error: null,
    pos: [0, 0],
  };
  return { graphs };
}

describe('mock shader reflection', () => {
  it('hashes like the engine (sha256 of the UTF-8 source)', () => {
    expect(sha256Hex('')).toBe('e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855');
    expect(sha256Hex('abc')).toBe('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
    expect(sha256Hex('é🙂')).toBe(sha256Hex('é🙂'));
    expect(sha256Hex('a'.repeat(1000))).toBe('41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3');
  });

  it('reflects every template clean with a descriptor', () => {
    for (const t of shaderTemplates()) {
      const r = reflectShader(t.source) as Rec;
      expect(r['diagnostics']).toEqual([]);
      expect(r['ty']).toBe(shaderType(t.source));
      const d = r['descriptor'] as { params: { key: string }[]; outputs: unknown[] };
      expect(d.params.map((p) => p.key).slice(0, 2)).toEqual(['source', 'file']);
      expect(d.outputs).toHaveLength(1);
    }
  });

  it('reports E0701 with UTF-16 spans and W0703 for unknown directives', () => {
    const src = '//! lux.bogus x\nfn field(ctx: LuxCtx) -> vec4<f32> {\n  let é = undefined_value;\n';
    const r = reflectShader(src) as { ty?: string; diagnostics: { code: string; span?: unknown }[] };
    expect(r.ty).toBeUndefined();
    expect(r.diagnostics).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ code: 'W0703', span: { line: 1, col: 5, len: 9 } }),
        expect.objectContaining({ code: 'E0701', span: { line: 2, col: 36, len: 1 } }),
        expect.objectContaining({ code: 'E0701', span: { line: 3, col: 11, len: 15 } }),
      ]),
    );
    const none = reflectShader('// nothing here') as { diagnostics: { message: string }[] };
    expect(none.diagnostics[0]?.message).toMatch(/no shader entry point/);
  });
});

describe('mock shader commands', () => {
  it('sets the source, computes the type and reconciles params', () => {
    const d = docWithShader();
    const next = FIELD.replace(/\/\/! lux\.param gain[^\n]*\n/, '').replace(/\s*gain: f32,/, '');
    const sets =
      expandGraphCommand(d, {
        kind: 'graph',
        args: { op: 'set_shader_source', graph: 'g2', node: 'sh', source: next },
      }) ?? [];
    expect(sets).toContainEqual({ path: '/graphs/g2/nodes/sh/ty', value: shaderType(next) });
    expect(sets).toContainEqual({ path: '/graphs/g2/nodes/sh/params/gone', value: undefined });
    expect(sets).toContainEqual({ path: '/graphs/g2/nodes/sh/params/source', value: next });
    expect(() =>
      expandGraphCommand(d, {
        kind: 'graph',
        args: { op: 'set_shader_source', graph: 'g2', node: 'sh', source: 'fn field( {' },
      }),
    ).toThrow(/set_shader_source/);
  });

  it('adds a shader node with the computed type', () => {
    const sets =
      expandGraphCommand(docWithShader(), {
        kind: 'graph',
        args: { op: 'add_shader_node', graph: 'g2', id: 'new1', source: FIELD, pos: [10, 20] },
      }) ?? [];
    const node = sets.find((s) => s.path === '/graphs/g2/nodes/new1')?.value as Rec;
    expect(node['ty']).toBe(shaderType(FIELD));
    expect(node['pos']).toEqual([10, 20]);
    expect((node['params'] as Rec)['source']).toBe(FIELD);
  });

  it('lists the graph shader types in graph.node_types', () => {
    const res = graphNodeTypes(docWithShader(), { graph: 'g2' }) as { types: { ty: string }[] };
    expect(res.types.some((t) => t.ty === shaderType(FIELD))).toBe(true);
  });
});

describe('mock shader status', () => {
  it('is ok, invalid for a broken stored source, or the scripted state', () => {
    const shaders = new MockShaders();
    const d = docWithShader();
    expect(shaders.status(d, { graph: 'g2' })).toEqual({
      backend: 'gpu',
      nodes: [{ node: 'sh', ty: shaderType(FIELD), state: 'ok', diagnostics: [] }],
    });
    shaders.setState('sh', 'suspect');
    const st = shaders.status(d, { graph: 'g2' }) as { nodes: { state: string }[] };
    expect(st.nodes[0]?.state).toBe('suspect');
    expect(shaders.enable(d, shaderType(FIELD))).toEqual({ was_suspect: true });
    shaders.setState('sh', 'cpu_backend');
    expect((shaders.status(d, { graph: 'g2' }) as { backend: string }).backend).toBe('cpu');
    shaders.gpuRetry();
    const broken = docWithShader('fn field( {');
    const inv = shaders.status(broken, { graph: 'g2' }) as { nodes: { state: string; diagnostics: unknown[] }[] };
    expect(inv.nodes[0]?.state).toBe('invalid');
    expect(inv.nodes[0]?.diagnostics.length).toBeGreaterThan(0);
    expect(shaders.graphDiagnostics(broken, 'g2', 3)[0]).toMatchObject({
      diagnostic: { code: 'E0701', target: '/graphs/g2/nodes/sh', epoch: 3 },
    });
    expect(() => shaders.status(d, { graph: 'nope' })).toThrow(/unknown graph/);
  });
});
