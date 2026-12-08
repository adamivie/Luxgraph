/**
 * Engine source spans ↔ editor offsets (07 §8.11, docs/dev/M1c-B3.md §3.4).
 *
 * The engine reports `SourceSpan {line, col, len}`: 1-based line, 1-based
 * UTF-16 column, length in UTF-16 code units (0 = point), lines split on `\n`
 * only. CodeMirror positions are UTF-16 offsets into the document, and the
 * editor keeps `\n` as the only line separator (`EditorState.lineSeparator`),
 * so `\r` stays an ordinary character and the source round-trips byte-exact
 * (its sha256 is the node type). Out-of-range spans are clamped, never thrown.
 */

import { type SourceSpan } from '@/gen/proto';

/** A half-open UTF-16 range `[from, to)` in a source. */
export interface SourceRange {
  readonly from: number;
  readonly to: number;
}

/** Line start offsets of a source (built once per text; O(log n) lookups). */
export class LineIndex {
  readonly text: string;
  readonly starts: readonly number[];

  constructor(text: string) {
    this.text = text;
    const starts = [0];
    for (let i = text.indexOf('\n'); i >= 0; i = text.indexOf('\n', i + 1)) starts.push(i + 1);
    this.starts = starts;
  }

  /** Number of lines (a trailing `\n` opens an empty last line). */
  get lineCount(): number {
    return this.starts.length;
  }

  /** Offset of the first character of 1-based `line` (clamped to the existing lines). */
  lineStart(line: number): number {
    const i = Math.min(Math.max(1, Math.trunc(line)), this.starts.length) - 1;
    return this.starts[i] ?? 0;
  }

  /** Offset just past the last character of 1-based `line`, excluding its `\n` (clamped). */
  lineEnd(line: number): number {
    const i = Math.min(Math.max(1, Math.trunc(line)), this.starts.length);
    const next = this.starts[i];
    return next === undefined ? this.text.length : next - 1;
  }

  /** The 1-based line containing `offset` (clamped to the text). */
  lineAt(offset: number): number {
    const at = clamp(offset, 0, this.text.length);
    let lo = 0;
    let hi = this.starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if ((this.starts[mid] ?? 0) <= at) lo = mid;
      else hi = mid - 1;
    }
    return lo + 1;
  }

  /** The 1-based line and UTF-16 column of `offset` (clamped to the text). */
  position(offset: number): { readonly line: number; readonly col: number } {
    const at = clamp(offset, 0, this.text.length);
    const line = this.lineAt(at);
    return { line, col: at - this.lineStart(line) + 1 };
  }
}

function clamp(v: number, lo: number, hi: number): number {
  if (!Number.isFinite(v)) return lo;
  return Math.min(Math.max(Math.trunc(v), lo), hi);
}

function isIdentUnit(code: number): boolean {
  return (
    (code >= 48 && code <= 57) || // 0-9
    (code >= 65 && code <= 90) || // A-Z
    (code >= 97 && code <= 122) || // a-z
    code === 95 // _
  );
}

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

/**
 * The editor range of an engine span: `len` 0 selects the token at the point
 * (to the end of the identifier, or one character), so a squiggle is always
 * visible; spans past the end of a line or the text are clamped.
 */
export function spanToRange(index: LineIndex, span: SourceSpan): SourceRange {
  const text = index.text;
  const line = clamp(span.line, 1, index.lineCount);
  const start = index.lineStart(line);
  const end = index.lineEnd(line);
  let from = clamp(start + clamp(span.col, 1, Number.MAX_SAFE_INTEGER) - 1, start, end);
  // Never start in the middle of a surrogate pair.
  if (from > start && isLowSurrogate(text.charCodeAt(from)) && isHighSurrogate(text.charCodeAt(from - 1))) from -= 1;
  const len = clamp(span.len, 0, Number.MAX_SAFE_INTEGER);
  const spanned = Math.min(from + len, end);
  if (spanned > from) return { from, to: spanned };
  // A point (or a span clamped to nothing at the end of its line): widen to the identifier at the point, else to one character (two for a surrogate pair).
  let to = from;
  while (to < end && isIdentUnit(text.charCodeAt(to))) to += 1;
  if (to === from && from < end) to = isHighSurrogate(text.charCodeAt(from)) && from + 1 < end ? from + 2 : from + 1;
  return { from, to };
}

/** The engine span of an editor range (for tests and "copy location"); the range is clamped to its first line. */
export function rangeToSpan(index: LineIndex, range: SourceRange): SourceSpan {
  const from = clamp(range.from, 0, index.text.length);
  const { line, col } = index.position(from);
  const to = clamp(range.to, from, index.lineEnd(line));
  return { line, col, len: to - from };
}

/** `line:col` of a span for display ("12:5"). */
export function spanLabel(span: SourceSpan): string {
  return `${String(span.line)}:${String(span.col)}`;
}
