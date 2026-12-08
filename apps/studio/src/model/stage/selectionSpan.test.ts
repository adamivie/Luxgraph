import { describe, expect, it } from 'vitest';

import { codePointsToUtf16, engineErrorSpan, localErrorSpan, utf8BytesToUtf16 } from './selection';

describe('selection error spans in characters (W11)', () => {
  // "tag:é & 😀?" — é is 1 UTF-16 unit / 2 UTF-8 bytes; 😀 is 2 units / 4 bytes.
  const text = 'tag:é & 😀?';

  it('converts code points and UTF-8 bytes to UTF-16 indices', () => {
    expect(codePointsToUtf16(text, 4)).toBe(4); // before é
    expect(codePointsToUtf16(text, 5)).toBe(5); // after é
    expect(codePointsToUtf16(text, 8)).toBe(8); // before 😀
    expect(codePointsToUtf16(text, 9)).toBe(10); // after 😀
    expect(codePointsToUtf16(text, 99)).toBe(text.length);
    expect(utf8BytesToUtf16(text, 4)).toBe(4);
    expect(utf8BytesToUtf16(text, 6)).toBe(5); // é took bytes 4–5
    expect(utf8BytesToUtf16(text, 13)).toBe(10); // 😀 took bytes 9–12
    expect(utf8BytesToUtf16(text, 11)).toBe(8); // inside 😀: rounds down
  });

  it('underlines the engine error by characters and reports the 1-based column', () => {
    // The `?` after the emoji: byte 13, character 9.
    const span = engineErrorSpan(text, { offset: 13, len: 1, char_offset: 9, char_len: 1 });
    expect(text.slice(span.start, span.end)).toBe('?');
    expect(span.column).toBe(10);
    // The emoji itself (one character, two UTF-16 units).
    const emoji = engineErrorSpan(text, { offset: 9, len: 4, char_offset: 8, char_len: 1 });
    expect(text.slice(emoji.start, emoji.end)).toBe('😀');
    expect(emoji.column).toBe(9);
  });

  it('falls back to byte offsets from engines without char fields', () => {
    const span = engineErrorSpan(text, { offset: 13, len: 1 });
    expect(text.slice(span.start, span.end)).toBe('?');
    expect(span.column).toBe(10);
  });

  it('gives local (UTF-16) errors the same column', () => {
    const span = localErrorSpan(text, { offset: 10, len: 1 });
    expect(text.slice(span.start, span.end)).toBe('?');
    expect(span.column).toBe(10);
  });
});
