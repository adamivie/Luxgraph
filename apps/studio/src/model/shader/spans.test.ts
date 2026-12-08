import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { LineIndex, rangeToSpan, spanLabel, spanToRange } from './spans';

describe('LineIndex', () => {
  it('splits on \\n only and counts a trailing newline as an empty last line', () => {
    const ix = new LineIndex('a\r\nbc\n');
    expect(ix.starts).toEqual([0, 3, 6]);
    expect(ix.lineCount).toBe(3);
    expect(ix.lineEnd(1)).toBe(2); // the \r stays on line 1 as a character
    expect(ix.lineEnd(3)).toBe(6);
  });

  it('maps offsets to 1-based line and UTF-16 column, clamped', () => {
    const ix = new LineIndex('ab\ncdé\n😀x');
    expect(ix.position(0)).toEqual({ line: 1, col: 1 });
    expect(ix.position(3)).toEqual({ line: 2, col: 1 });
    expect(ix.position(5)).toEqual({ line: 2, col: 3 });
    // astral: two code units
    expect(ix.position(9)).toEqual({ line: 3, col: 3 });
    expect(ix.position(-4)).toEqual({ line: 1, col: 1 });
    expect(ix.position(1000)).toEqual({ line: 3, col: 4 });
    expect(ix.position(Number.NaN)).toEqual({ line: 1, col: 1 });
  });

  it('handles the empty text', () => {
    const ix = new LineIndex('');
    expect(ix.lineCount).toBe(1);
    expect(ix.position(0)).toEqual({ line: 1, col: 1 });
    expect(spanToRange(ix, { line: 1, col: 1, len: 0 })).toEqual({ from: 0, to: 0 });
  });
});

describe('spanToRange', () => {
  const src = 'fn f() {\n  let é = undefinedthing;\n  return 😀x;\n}';
  const ix = new LineIndex(src);

  it('maps ASCII spans exactly', () => {
    expect(spanToRange(ix, { line: 1, col: 4, len: 1 })).toEqual({ from: 3, to: 4 });
  });

  it('counts BMP characters as one code unit', () => {
    const r = spanToRange(ix, { line: 2, col: 11, len: 14 });
    expect(src.slice(r.from, r.to)).toBe('undefinedthing');
  });

  it('counts astral characters as two code units', () => {
    const r = spanToRange(ix, { line: 3, col: 10, len: 2 });
    expect(src.slice(r.from, r.to)).toBe('😀');
    const after = spanToRange(ix, { line: 3, col: 12, len: 1 });
    expect(src.slice(after.from, after.to)).toBe('x');
  });

  it('never starts inside a surrogate pair', () => {
    const r = spanToRange(ix, { line: 3, col: 11, len: 1 });
    expect(src.slice(r.from, r.to)).toBe('😀'.charAt(0));
    expect(r.from).toBe(src.indexOf('😀'));
  });

  it('widens a point to the identifier, else one character', () => {
    const r = spanToRange(ix, { line: 2, col: 11, len: 0 });
    expect(src.slice(r.from, r.to)).toBe('undefinedthing');
    const semi = spanToRange(ix, { line: 2, col: 25, len: 0 });
    expect(src.slice(semi.from, semi.to)).toBe(';');
    const emoji = spanToRange(ix, { line: 3, col: 10, len: 0 });
    expect(src.slice(emoji.from, emoji.to)).toBe('😀');
  });

  it('clamps spans past the end of a line, a text and before the start', () => {
    expect(spanToRange(ix, { line: 1, col: 7, len: 50 })).toEqual({ from: 6, to: 8 });
    const pastLine = spanToRange(ix, { line: 1, col: 99, len: 3 });
    expect(pastLine).toEqual({ from: 8, to: 8 });
    const pastText = spanToRange(ix, { line: 99, col: 1, len: 1 });
    expect(src.slice(pastText.from, pastText.to)).toBe('}');
    expect(spanToRange(ix, { line: 0, col: 0, len: 2 })).toEqual({ from: 0, to: 2 });
  });

  it('keeps \\r as a column (CRLF sources)', () => {
    const crlf = 'a\r\nbad\r\n';
    const c = new LineIndex(crlf);
    const r = spanToRange(c, { line: 2, col: 1, len: 3 });
    expect(crlf.slice(r.from, r.to)).toBe('bad');
    const cr = spanToRange(c, { line: 1, col: 2, len: 1 });
    expect(crlf.slice(cr.from, cr.to)).toBe('\r');
  });

  it('handles the last line without a newline', () => {
    const t = 'a\nlast';
    const r = spanToRange(new LineIndex(t), { line: 2, col: 1, len: 10 });
    expect(t.slice(r.from, r.to)).toBe('last');
  });
});

describe('rangeToSpan', () => {
  it('is the inverse of spanToRange on in-range spans (property)', () => {
    const text = fc
      .array(fc.constantFrom('a', 'é', '😀', ' ', '\n', '\r', '_', '9'), { maxLength: 80 })
      .map((cs) => cs.join(''));
    fc.assert(
      fc.property(text, fc.nat(), fc.nat(), fc.nat(), (t, l, c, n) => {
        const ix = new LineIndex(t);
        const line = (l % ix.lineCount) + 1;
        const start = ix.lineStart(line);
        const width = ix.lineEnd(line) - start;
        if (width === 0) return;
        const col = (c % width) + 1;
        const len = (n % (width - col + 1)) + 1;
        // Spans from the engine never split a surrogate pair.
        const from = start + col - 1;
        const isLow = (i: number): boolean => /[\uDC00-\uDFFF]/.test(t.charAt(i));
        if (isLow(from) || isLow(from + len)) return;
        const span = { line, col, len };
        expect(rangeToSpan(ix, spanToRange(ix, span))).toEqual(span);
      }),
    );
  });

  it('clamps a range to its first line', () => {
    const ix = new LineIndex('ab\ncd');
    expect(rangeToSpan(ix, { from: 1, to: 5 })).toEqual({ line: 1, col: 2, len: 1 });
  });

  it('labels spans as line:col', () => {
    expect(spanLabel({ line: 12, col: 5, len: 3 })).toBe('12:5');
  });
});
