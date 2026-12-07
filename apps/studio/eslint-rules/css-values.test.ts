import { describe, expect, it } from 'vitest';

import {
  findFilterFunctions,
  findNamedColors,
  findRawColors,
  findRawShadowDeclarations,
  isColorProperty,
  isReferenceOnlyValue,
  NAMED_COLORS,
  stripVarRefs,
} from './css-values.js';

describe('stripVarRefs', () => {
  it('removes var() including nested fallbacks', () => {
    expect(stripVarRefs('a var(--x) b')).toBe('a   b');
    expect(stripVarRefs('var(--a, var(--b, 1px))')).toBe(' ');
    expect(stripVarRefs('calc(var(--g) * 0.9)')).toBe('calc(  * 0.9)');
  });
  it('does not treat identifiers ending in "var(" as references', () => {
    expect(stripVarRefs('myvar(1)')).toBe('myvar(1)');
  });
  it('keeps unbalanced input verbatim', () => {
    expect(stripVarRefs('x var(--a')).toBe('x var(--a');
  });
});

describe('findRawColors', () => {
  it('finds hex colours of every length', () => {
    expect(findRawColors('#abc #abcd #aabbcc #aabbccdd')).toEqual(['#abc', '#abcd', '#aabbcc', '#aabbccdd']);
  });
  it('requires three literal channels in colour functions', () => {
    expect(findRawColors('rgba(0,0,0,0.5)')).toEqual(['rgba(0,0,0,0.5)']);
    expect(findRawColors('rgb(var(--c) / 0.5)')).toEqual([]);
    expect(findRawColors('lab(50% 40 59.5)')).toEqual(['lab(50% 40 59.5)']);
  });
  it('ignores look-alikes', () => {
    expect(findRawColors('setColor(1, 2, 3)')).toEqual([]);
    expect(findRawColors('item #12 of #1234567')).toEqual([]);
  });
});

describe('named colours', () => {
  it('has the 148 CSS named colours (minus hue-less keywords)', () => {
    expect(NAMED_COLORS.size).toBe(148);
    expect(NAMED_COLORS.has('transparent')).toBe(false);
    expect(NAMED_COLORS.has('rebeccapurple')).toBe(true);
  });
  it('finds named colours as whole words outside var()/url()', () => {
    expect(findNamedColors('1px solid red')).toEqual(['red']);
    expect(findNamedColors('var(--red) url(#white)')).toEqual([]);
    expect(findNamedColors('reddish')).toEqual([]);
  });
});

describe('isColorProperty', () => {
  it.each(['color', 'backgroundColor', 'background', 'border-top-color', 'fill', 'stroke', 'outline', 'stopColor'])(
    '%s carries colour',
    (name) => {
      expect(isColorProperty(name)).toBe(true);
    },
  );
  it.each(['width', 'title', 'label', 'opacity', 'display'])('%s does not', (name) => {
    expect(isColorProperty(name)).toBe(false);
  });
});

describe('shadow / filter values', () => {
  it('accepts references and keywords only', () => {
    expect(isReferenceOnlyValue('none')).toBe(true);
    expect(isReferenceOnlyValue('var(--a), var(--b)')).toBe(true);
    expect(isReferenceOnlyValue('url(#f) !important')).toBe(true);
    expect(isReferenceOnlyValue('\0x\0, \0y\0', '\0x\0')).toBe(false);
    expect(isReferenceOnlyValue('$, $', '$')).toBe(true);
    expect(isReferenceOnlyValue('0 0 1px var(--c)')).toBe(false);
  });
  it('finds raw declarations in CSS text', () => {
    expect(findRawShadowDeclarations('a{box-shadow: var(--s)}')).toEqual([]);
    expect(findRawShadowDeclarations('a{box-shadow: 0 0 1px var(--s)}')).toEqual(['box-shadow: 0 0 1px var(--s)']);
    expect(findRawShadowDeclarations('backdrop-filter:blur(2px);')).toEqual(['backdrop-filter: blur(2px)']);
  });
  it('finds literal filter functions', () => {
    expect(findFilterFunctions('blur(18px) saturate(1.4)')).toEqual(['blur(1', 'saturate(1']);
    expect(findFilterFunctions('blur(var(--b))')).toEqual([]);
  });
});
