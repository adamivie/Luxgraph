import { describe, expect, it } from 'vitest';

import { graphCommand } from '../graph/commands';
import { addShaderNodeOp, APPLY_BLOCKERS, applyBlocker, setShaderSourceOp } from './apply';
import { paramsMembers, scanDirectives } from './directives';
import { DEFAULT_MEMO, isDefaultMemo, memoKey, memoKeyParts, memoProjectPrefix, parseMemo } from './persist';
import { bannerFor, parseShaderStatus, SHADER_BUILD_STATES } from './status';
import { LUX_CTX_FIELDS, LUX_FRAME_FIELDS, PRELUDE_FUNCTIONS, PRELUDE_NAMES } from './prelude';
import { flavourOf, shaderTemplate, shaderTemplates } from './templates';

/** The engine's prelude (`lux-graph`), read from the repo. */
const PRELUDE = Object.values(
  import.meta.glob<string>('../../../../../crates/lux-graph/src/shader/prelude.wgsl', {
    query: '?raw',
    import: 'default',
    eager: true,
  }),
)[0];

describe('apply', () => {
  it('builds one set_shader_source without params (the engine reconciles)', () => {
    expect(graphCommand(setShaderSourceOp('g', 'n', 'src'))).toEqual({
      kind: 'graph',
      args: { op: 'set_shader_source', graph: 'g', node: 'n', source: 'src' },
    });
  });

  it('builds add_shader_node with a client id and no type', () => {
    expect(addShaderNodeOp('g', 'N1', 'src', [10, 20], 'Field shader')).toEqual({
      op: 'add_shader_node',
      graph: 'g',
      id: 'N1',
      source: 'src',
      pos: [10, 20],
      label: 'Field shader',
    });
    expect(addShaderNodeOp('g', 'N1', 'src', [0, 0], null)).not.toHaveProperty('label');
  });

  it('blocks apply by reason, in priority order', () => {
    const base = { draft: 'b', applied: 'a', reflectedSource: 'b', reflectHasErrors: false, readOnlyReason: null };
    expect(applyBlocker(base)).toBeNull();
    expect(applyBlocker({ ...base, readOnlyReason: 'Show mode' })).toBe('Show mode');
    expect(applyBlocker({ ...base, draft: 'a', reflectedSource: 'a' })).toBe(APPLY_BLOCKERS.unchanged);
    expect(applyBlocker({ ...base, reflectedSource: 'old' })).toBe(APPLY_BLOCKERS.reflecting);
    expect(applyBlocker({ ...base, reflectedSource: null })).toBe(APPLY_BLOCKERS.reflecting);
    expect(applyBlocker({ ...base, reflectHasErrors: true })).toBe(APPLY_BLOCKERS.errors);
  });
});

describe('status', () => {
  it('narrows shader.status and drops unknown states', () => {
    expect(parseShaderStatus(null)).toBeNull();
    expect(parseShaderStatus({ backend: 'metal', nodes: [] })).toBeNull();
    expect(
      parseShaderStatus({
        backend: 'gpu',
        nodes: [
          {
            node: 'n',
            ty: 'user.shader:a',
            state: 'suspect',
            diagnostics: [{ code: 'W0704', message: 'm', severity: 'Warning' }],
          },
          { node: 'm', ty: 'user.shader:b', state: 'exploded' },
          { node: 'k', ty: 'user.shader:c', state: 'ok' },
        ],
      }),
    ).toEqual({
      backend: 'gpu',
      nodes: [
        {
          node: 'n',
          ty: 'user.shader:a',
          state: 'suspect',
          diagnostics: [{ code: 'W0704', message: 'm', severity: 'Warning', target: null }],
        },
        { node: 'k', ty: 'user.shader:c', state: 'ok', diagnostics: [] },
      ],
    });
  });

  it('keeps the host chain of a node inside an inline subgraph (C1 §6.6)', () => {
    expect(
      parseShaderStatus({
        backend: 'gpu',
        nodes: [
          { node: 'a', ty: 'user.shader:a', state: 'ok' },
          { node: 'b', at: ['h1', 'h2'], ty: 'user.shader:b', state: 'ok' },
          { node: 'c', at: [7], ty: 'user.shader:c', state: 'ok' },
        ],
      })?.nodes,
    ).toEqual([
      { node: 'a', ty: 'user.shader:a', state: 'ok', diagnostics: [] },
      { node: 'b', at: ['h1', 'h2'], ty: 'user.shader:b', state: 'ok', diagnostics: [] },
    ]);
  });

  it('has a banner with glyph and text for every non-ok state', () => {
    for (const state of SHADER_BUILD_STATES) {
      const b = bannerFor({ node: 'n', ty: 't', state, diagnostics: [] });
      if (state === 'ok') {
        expect(b).toBeNull();
        continue;
      }
      expect(b?.glyph).not.toBe('');
      expect(b?.title).not.toBe('');
      expect(b?.state).toBe(state);
    }
  });

  it('offers the state actions and the driver message', () => {
    const msg = { severity: 'Error' as const, code: 'E0707', message: 'GPU pipeline rejected shader: too big' };
    const lastGood = bannerFor({ node: 'n', ty: 't', state: 'rejected_last_good', diagnostics: [msg] });
    expect(lastGood).toMatchObject({ tone: 'warning', detail: msg.message, actions: ['show_problem'] });
    expect(lastGood?.title).toMatch(/Last good version running/);
    const black = bannerFor({ node: 'n', ty: 't', state: 'rejected_black', diagnostics: [msg] });
    expect(black?.tone).toBe('error');
    expect(black?.detail).toMatch(/No earlier version has run in this engine session/);
    expect(bannerFor({ node: 'n', ty: 't', state: 'suspect' })?.actions).toEqual(['enable_shader']);
    expect(bannerFor({ node: 'n', ty: 't', state: 'cpu_backend' })?.actions).toEqual(['retry_gpu']);
    expect(bannerFor({ node: 'n', ty: 't', state: 'invalid' })?.actions).toEqual([]);
  });
});

describe('persist', () => {
  it('keys memos per project, graph and node and parses keys back', () => {
    const k = memoKey('proj', 'g1', 'n1');
    expect(k).toBe('shaderEditor:proj:g1:n1');
    expect(memoKeyParts(k, 'proj')).toEqual({ graph: 'g1', node: 'n1' });
    expect(memoKeyParts(k, 'other')).toBeNull();
    expect(memoKeyParts(`${memoProjectPrefix('proj')}nocolon`, 'proj')).toBeNull();
  });

  it('parses garbage, partial and old memos defensively', () => {
    expect(parseMemo(null)).toBeNull();
    expect(parseMemo('x')).toBeNull();
    expect(parseMemo([])).toBeNull();
    expect(parseMemo({})).toEqual(DEFAULT_MEMO);
    expect(
      parseMemo({
        draft: 'd',
        base: 'b',
        anchor: 3.7,
        head: -1,
        scrollTop: 'x',
        folds: [[1, 4], [5, 2], 'x', [1, 2, 3]],
        autoApply: false,
        problemsOpen: true,
      }),
    ).toEqual({
      draft: 'd',
      base: 'b',
      anchor: 3,
      head: 0,
      scrollTop: 0,
      folds: [[1, 4]],
      autoApply: false,
      problemsOpen: true,
    });
    expect(parseMemo({ base: 'b' })?.base).toBeNull();
  });

  it('recognizes a default memo', () => {
    expect(isDefaultMemo(DEFAULT_MEMO)).toBe(true);
    expect(isDefaultMemo({ ...DEFAULT_MEMO, autoApply: false })).toBe(false);
    expect(isDefaultMemo({ ...DEFAULT_MEMO, draft: '' })).toBe(false);
  });
});

describe('prelude', () => {
  const prelude = PRELUDE ?? '';
  it('reads the engine prelude', () => {
    expect(prelude).toContain('struct LuxCtx');
  });

  it('lists every exported lux_ helper of the engine prelude', () => {
    const helpers = [...prelude.matchAll(/\bfn\s+(lux_\w+)/g)].map((m) => m[1]);
    expect(helpers.length).toBeGreaterThan(10);
    expect(PRELUDE_FUNCTIONS.map((f) => f.name).sort()).toEqual([...helpers].sort());
  });

  it('lists the LuxCtx and LuxFrame fields in declaration order', () => {
    const fields = (name: string): string[] => {
      const body = new RegExp(`struct ${name} \\{([^}]*)\\}`).exec(prelude)?.[1] ?? '';
      return [...body.matchAll(/(\w+)\s*:/g)].map((m) => m[1] ?? '');
    };
    expect(LUX_CTX_FIELDS.map((f) => f.name)).toEqual(fields('LuxCtx'));
    expect(LUX_FRAME_FIELDS.map((f) => f.name)).toEqual(fields('LuxFrame'));
  });
});

describe('templates', () => {
  it('has one template per executable flavour, in order', () => {
    expect(shaderTemplates().map((t) => t.flavour)).toEqual(['field', 'pixel', 'image']);
    for (const t of shaderTemplates()) {
      expect(shaderTemplate(t.flavour)).toBe(t);
      expect(flavourOf(t.source)).toBe(t.flavour);
    }
  });

  it('declares a directive for every Params member, by name and in order', () => {
    for (const t of shaderTemplates()) {
      const params = scanDirectives(t.source)
        .filter((d) => d.kind === 'param')
        .map((d) => d.name);
      expect(params).toEqual(paramsMembers(t.source).map((m) => m.name));
      // no unknown kinds or legacy directives
      expect(scanDirectives(t.source).every((d) => d.kind !== null)).toBe(true);
    }
  });

  it('uses only prelude names that exist', () => {
    for (const t of shaderTemplates()) {
      for (const m of t.source.matchAll(/\b(lux_\w+)/g)) expect(PRELUDE_NAMES.has(m[1] ?? '')).toBe(true);
    }
  });

  it('detects flavours', () => {
    expect(flavourOf('fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {}')).toBe('image');
    expect(flavourOf('fn field(c: LuxCtx) -> f32 {} fn pixel(c: LuxCtx, i: u32) -> vec4<f32> {}')).toBeNull();
    expect(flavourOf('@compute @workgroup_size(1) fn main() {}')).toBeNull();
  });
});
