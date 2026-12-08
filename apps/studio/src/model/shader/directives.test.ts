import { describe, expect, it } from 'vitest';

import { paramsMembers, scanDirectiveLine, scanDirectives, stripComments } from './directives';

function roles(text: string): [string, string][] {
  const d = scanDirectiveLine(text, 1);
  if (d === null) return [];
  return d.tokens.map((t) => [text.slice(t.range.from, t.range.to), t.role]);
}

describe('scanDirectives', () => {
  it('tokenizes a param line with every role', () => {
    expect(roles('//! lux.param gain : f32 = 0.5 range(0, 4) unit(hz) label("Gain")')).toEqual([
      ['//!', 'marker'],
      ['lux.param', 'kind'],
      ['gain', 'name'],
      [':', 'punct'],
      ['f32', 'type'],
      ['=', 'punct'],
      ['0.5', 'number'],
      ['range', 'attr'],
      ['(', 'punct'],
      ['0', 'number'],
      [',', 'punct'],
      ['4', 'number'],
      [')', 'punct'],
      ['unit', 'attr'],
      ['(', 'punct'],
      ['hz', 'type'],
      [')', 'punct'],
      ['label', 'attr'],
      ['(', 'punct'],
      ['"Gain"', 'string'],
      [')', 'punct'],
    ]);
  });

  it('reads enum types, identifier defaults, colours, negative and exponent numbers', () => {
    expect(roles('//! lux.param mode : enum(a, b) = b')).toEqual([
      ['//!', 'marker'],
      ['lux.param', 'kind'],
      ['mode', 'name'],
      [':', 'punct'],
      ['enum', 'type'],
      ['(', 'punct'],
      ['a', 'type'],
      [',', 'punct'],
      ['b', 'type'],
      [')', 'punct'],
      ['=', 'punct'],
      ['b', 'type'],
    ]);
    expect(roles('//! lux.param tint : color = #ff8000').slice(-1)).toEqual([['#ff8000', 'number']]);
    expect(roles('//! lux.param x : f32 = -1e-3').slice(-1)).toEqual([['-1e-3', 'number']]);
    expect(roles('//! lux.param on : bool = true').slice(-1)).toEqual([['true', 'number']]);
  });

  it('reads node attributes and input/output bodies', () => {
    expect(roles('//! lux.node name="Plasma" loop_limit=8192')).toEqual([
      ['//!', 'marker'],
      ['lux.node', 'kind'],
      ['name', 'attr'],
      ['=', 'punct'],
      ['"Plasma"', 'string'],
      ['loop_limit', 'attr'],
      ['=', 'punct'],
      ['8192', 'number'],
    ]);
    expect(roles('//! lux.output out : texture size(512, 256)').map((r) => r[1])).toEqual([
      'marker',
      'kind',
      'name',
      'punct',
      'type',
      'attr',
      'punct',
      'number',
      'punct',
      'number',
      'punct',
    ]);
    const input = scanDirectiveLine('  //! lux.input src : frame', 4, 100);
    expect(input?.kind).toBe('input');
    expect(input?.name).toBe('src');
    expect(input?.line).toBe(4);
    expect(input?.tokens[0]?.range).toEqual({ from: 102, to: 105 });
  });

  it('marks unknown kinds and legacy @ directives without a kind', () => {
    const unknown = scanDirectiveLine('//! lux.foo bar', 1);
    expect(unknown?.kind).toBeNull();
    expect(unknown?.tokens.map((t) => t.role)).toEqual(['marker', 'unknown', 'unknown']);
    const legacy = scanDirectiveLine('//! @param gain f32', 1);
    expect(legacy?.kind).toBeNull();
    expect(legacy?.tokens.map((t) => t.role)).toEqual(['marker', 'unknown']);
    expect(roles('//!')).toEqual([['//!', 'marker']]);
  });

  it('ignores ordinary comments and code', () => {
    expect(scanDirectiveLine('// lux.param x : f32', 1)).toBeNull();
    expect(scanDirectiveLine('let a = 1; //! lux.param', 1)).toBeNull();
  });

  it('scans every line of a source with absolute offsets', () => {
    const src = 'fn x() {}\n//! lux.param a : f32\r\n//! lux.param b : i32';
    const ds = scanDirectives(src);
    expect(ds.map((d) => [d.line, d.name])).toEqual([
      [2, 'a'],
      [3, 'b'],
    ]);
    const nameB = ds[1]?.tokens.find((t) => t.role === 'name');
    expect(nameB === undefined ? '' : src.slice(nameB.range.from, nameB.range.to)).toBe('b');
  });
});

describe('paramsMembers', () => {
  it('reads the members of struct Params in order, ignoring comments', () => {
    const src =
      '/* struct Params { nope: f32 } */\nstruct Params {\n  gain: f32, // the gain\n  tint: vec4<f32>,\n  @align(16) n: u32\n}';
    expect(paramsMembers(src)).toEqual([
      { name: 'gain', type: 'f32' },
      { name: 'tint', type: 'vec4<f32>' },
      { name: 'n', type: 'u32' },
    ]);
    expect(paramsMembers('fn field() {}')).toEqual([]);
  });

  it('blanks nested block comments keeping offsets', () => {
    const s = 'a /* b /* c */ d */ e // f\ng';
    const out = stripComments(s);
    expect(out.length).toBe(s.length);
    expect(out.replace(/ +/g, ' ')).toBe('a e \ng');
  });
});
