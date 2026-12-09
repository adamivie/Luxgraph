import { CompletionContext } from '@codemirror/autocomplete';
import { StringStream } from '@codemirror/language';
import { EditorState } from '@codemirror/state';
import { describe, expect, it } from 'vitest';

import { type Diagnostic } from '@/gen/proto';
import { LineIndex, shaderTemplates } from '@/model';

import { sortDiagnostics } from './diagnosticOrder';
import { retryNote } from './ShaderBuildBanner';
import { nodeOfTarget } from './focusRequest';
import { minimalChange } from './ShaderCodeEditor';
import { shaderCompletionSource } from './shaderCompletions';
import { toCmDiagnostics } from './shaderLint';
import { problemCount } from './ShaderProblems';
import {
  searchShaderTemplates,
  templateDescriptorJson,
  templateFlavour,
  templatesOffered,
  templateType,
} from './templateHits';
import { isStatusOf } from './useShaderStatus';
import { type WgslState, wgslStartState, wgslToken } from './wgslLanguage';

function tokens(lines: readonly string[]): [string, string | null][][] {
  const state: WgslState = wgslStartState();
  return lines.map((line) => {
    const out: [string, string | null][] = [];
    const s = new StringStream(line, 4, 4);
    while (!s.eol()) {
      const start = s.pos;
      const style = wgslToken(s, state);
      if (s.pos === start) s.pos += 1;
      const text = line.slice(start, s.pos);
      if (text.trim() !== '') out.push([text, style]);
      s.start = s.pos;
    }
    return out;
  });
}

const styleOf = (rows: [string, string | null][][], text: string): string | null | undefined =>
  rows.flat().find(([t]) => t === text)?.[1];

describe('WGSL tokenizer', () => {
  it('styles keywords, types, attributes, numbers, builtins, prelude, definitions and members', () => {
    const rows = tokens([
      '@compute @workgroup_size(64) fn field(ctx: LuxCtx) -> vec4<f32> {',
      '  let t = ctx.time * 0x1Fu + 1e-3f;',
      '  return vec4f(sin(t), lux_hash11(7u), mix(0.5h, 1.0, 0.25), 1.0);',
      '}',
    ]);
    expect(styleOf(rows, '@compute')).toBe('attributeName');
    expect(styleOf(rows, '@workgroup_size')).toBe('attributeName');
    expect(styleOf(rows, 'fn')).toBe('keyword');
    expect(styleOf(rows, 'field')).toBe('definition');
    expect(styleOf(rows, 'LuxCtx')).toBe('typeName');
    expect(styleOf(rows, 'vec4')).toBe('typeName');
    expect(styleOf(rows, 'time')).toBe('propertyName');
    expect(styleOf(rows, '0x1Fu')).toBe('number');
    expect(styleOf(rows, '1e-3f')).toBe('number');
    expect(styleOf(rows, '0.5h')).toBe('number');
    expect(styleOf(rows, 'sin')).toBe('luxBuiltin');
    expect(styleOf(rows, 'lux_hash11')).toBe('luxPrelude');
    expect(styleOf(rows, 't')).toBe('definition');
  });

  it('keeps nested block comments across lines and styles directive lines by role', () => {
    const rows = tokens([
      '/* outer /* inner */ still comment',
      'end */ fn',
      '//! lux.param gain : f32 = 1 range(0, 4) label("Gain")',
      '//! lux.bogus x',
      '// plain comment',
    ]);
    expect(rows[0]?.every(([, s]) => s === 'blockComment')).toBe(true);
    expect(rows[1]?.[0]?.[1]).toBe('blockComment');
    expect(rows[1]?.[1]).toEqual(['fn', 'keyword']);
    expect(styleOf(rows, '//!')).toBe('luxDirectiveMarker');
    expect(styleOf(rows, 'lux.param')).toBe('luxDirective');
    expect(styleOf(rows, 'gain')).toBe('definition');
    expect(styleOf(rows, 'f32')).toBe('typeName');
    expect(styleOf(rows, 'range')).toBe('attributeName');
    expect(styleOf(rows, '"Gain"')).toBe('string');
    expect(styleOf(rows, 'lux.bogus')).toBe('invalid');
    expect(rows[4]?.[0]?.[1]).toBe('lineComment');
  });

  it('tokenizes every template without invalid tokens', () => {
    for (const t of shaderTemplates()) {
      const rows = tokens(t.source.split('\n'));
      expect(rows.flat().filter(([, s]) => s === 'invalid')).toEqual([]);
    }
  });
});

function complete(doc: string, explicit = false) {
  const state = EditorState.create({ doc });
  return shaderCompletionSource(new CompletionContext(state, doc.length, explicit));
}

describe('completions', () => {
  it('completes directive kinds, param types, attributes, curves and units', () => {
    expect(complete('//! lux.')?.options.map((o) => o.label)).toEqual([
      'lux.node',
      'lux.param',
      'lux.input',
      'lux.output',
    ]);
    expect(complete('//! lux.param gain : ')?.options.map((o) => o.label)).toContain('color');
    expect(complete('//! lux.input src : ')?.options.map((o) => o.label)).toEqual(['texture', 'frame']);
    expect(complete('//! lux.param gain : f32 = 1 ra')?.options.map((o) => o.label)).toContain('range');
    expect(complete('//! lux.param gain : f32 = 1 curve(')?.options.map((o) => o.label)).toEqual([
      'linear',
      'log',
      'exp',
    ]);
    expect(complete('//! lux.param gain : f32 = 1 unit(')?.options.map((o) => o.label)).toContain('hz');
    expect(complete('//! lux.node na')?.options.map((o) => o.label)).toContain('name');
  });

  it('completes ctx fields, the source Params members, and WGSL + prelude names', () => {
    expect(complete('fn field(ctx: LuxCtx) { ctx.')?.options.map((o) => o.label)).toContain('strand_u');
    const src = 'struct Params { gain: f32, speed: f32 }\nfn f() { params.';
    expect(complete(src)?.options.map((o) => o.label)).toEqual(['gain', 'speed']);
    const words = complete('fn f() { lux_')?.options.map((o) => o.label) ?? [];
    expect(words).toContain('lux_hash11');
    expect(words).toContain('textureSample');
    expect(words).toContain('vec4f');
    expect(complete('// a comment le')).toBeNull();
  });
});

describe('diagnostics', () => {
  const diags: Diagnostic[] = [
    { severity: 'Warning', code: 'W0703', message: 'unknown directive', span: { line: 1, col: 5, len: 9 } },
    { severity: 'Error', code: 'E0701', message: 'no definition', span: { line: 2, col: 3, len: 0 } },
    { severity: 'Info', code: 'I0705', message: 'note' },
  ];

  it('maps spans to exact editor ranges, errors first, spanless at line 1', () => {
    const text = '//! lux.bogus x\n  nope();\n';
    const cm = toCmDiagnostics(new LineIndex(text), diags);
    expect(cm.map((d) => [d.severity, d.from, d.to])).toEqual([
      ['error', 18, 22],
      ['warning', 4, 13],
      ['info', 0, 1],
    ]);
    expect(cm[0]?.message).toBe('E0701: no definition');
  });

  it('orders and counts problems', () => {
    expect(sortDiagnostics(diags).map((d) => d.code)).toEqual(['E0701', 'W0703', 'I0705']);
    expect(problemCount(diags)).toBe('1 error, 1 warning, 1 note');
    expect(problemCount([])).toBe('No problems');
  });

  it('reads the node a diagnostic targets', () => {
    expect(nodeOfTarget('/graphs/g1/nodes/n2/params/x')).toEqual({ graph: 'g1', node: 'n2' });
    expect(nodeOfTarget('/stage/props/p')).toBeNull();
    expect(nodeOfTarget(null)).toBeNull();
  });
});

describe('editor helpers', () => {
  it('computes the minimal single change between texts', () => {
    expect(minimalChange('abc', 'abc')).toBeNull();
    expect(minimalChange('hello world', 'hello brave world')).toEqual({ from: 6, to: 6, insert: 'brave ' });
    expect(minimalChange('aaa', 'aa')).toEqual({ from: 2, to: 3, insert: '' });
    expect(minimalChange('', 'x')).toEqual({ from: 0, to: 0, insert: 'x' });
  });
});

describe('palette templates', () => {
  it('are offered inside inline subgraphs when the engine addresses them with `at` (C1 §6.6)', () => {
    const top = { root: 'g', chain: [] };
    const inner = { root: 'g', chain: ['h1'] };
    expect(templatesOffered(top, 'Content', false)).toBe(true);
    expect(templatesOffered(inner, 'Content', true)).toBe(true);
    expect(templatesOffered(inner, 'Library', true)).toBe(true);
    // An engine without `graph.at.v1` cannot create a shader node there.
    expect(templatesOffered(inner, 'Content', false)).toBe(false);
    expect(templatesOffered(top, 'Control', true)).toBe(false);
    expect(templatesOffered(null, 'Content', true)).toBe(false);
  });

  it('match a build state by node and host chain', () => {
    const st = { node: 'n', ty: 't', state: 'ok' as const, diagnostics: [] };
    expect(isStatusOf(st, [], 'n')).toBe(true);
    expect(isStatusOf(st, ['h'], 'n')).toBe(false);
    expect(isStatusOf({ ...st, at: ['h'] }, ['h'], 'n')).toBe(true);
    expect(isStatusOf({ ...st, at: ['h'] }, [], 'n')).toBe(false);
    expect(isStatusOf({ ...st, at: ['h', 'k'] }, ['h', 'j'], 'n')).toBe(false);
    expect(isStatusOf(st, [], 'm')).toBe(false);
  });

  it('finds the templates by shader words and keeps flavour order for an empty query', () => {
    const none = new Map();
    expect(searchShaderTemplates('', none).map((h) => h.template.flavour)).toEqual(['field', 'pixel', 'image']);
    expect(searchShaderTemplates('wgsl', none)).toHaveLength(3);
    expect(searchShaderTemplates('new', none)).toHaveLength(3);
    expect(searchShaderTemplates('pixel shader', none)[0]?.template.flavour).toBe('pixel');
    expect(searchShaderTemplates('image', none)[0]?.template.flavour).toBe('image');
    expect(searchShaderTemplates('zzz', none)).toEqual([]);
  });

  it('rewrites a reflected descriptor as its template entry', () => {
    const t = shaderTemplates()[0];
    if (t === undefined) throw new Error('no template');
    const json = templateDescriptorJson(t, { ty: 'user.shader:abc', label: 'Gradient field', doc: '' }) as Record<
      string,
      unknown
    >;
    expect(json['ty']).toBe(templateType('field'));
    expect(json['label']).toBe('Field shader');
    expect(String(json['doc'])).toMatch(/^New WGSL shader node/);
    expect(templateFlavour(templateType('image'))).toBe('image');
    expect(templateFlavour('lux.gen.solid@1')).toBeNull();
    expect(templateDescriptorJson(t, null)).toBeNull();
  });
});

describe('Retry GPU feedback', () => {
  it('says why a retry did not start, and that one did', () => {
    expect(retryNote('engine.gpu_retry', { started: false, detail: 'the engine was started with --gpu off' })).toEqual({
      severity: 'warn',
      message: 'The GPU was not retried: the engine was started with --gpu off.',
    });
    expect(retryNote('engine.gpu_retry', { started: true, detail: 'creating a GPU device in the background' })).toEqual(
      {
        severity: 'info',
        message: 'Retrying the GPU: creating a GPU device in the background.',
      },
    );
    expect(retryNote('shader.enable', { was_suspect: true })).toBeNull();
    expect(retryNote('engine.gpu_retry', null)).toBeNull();
  });
});
