/**
 * Engine source spans ↔ editor offsets (07 §8.11, docs/dev/M1c-B3.md §3.4).
 *
 * The engine reports `SourceSpan {line, col, len}`: 1-based line, 1-based
 * UTF-16 column, length in UTF-16 code units (0 = point), lines split on `\n`
 * only. CodeMirror positions are UTF-16 offsets into the document, and the
 * editor keeps `\n` as the only line separator (`EditorState.lineSeparator`),
 * so `\r` stays an ordinary character and the source round-trips byte-exact
 * (its sha256 is the node type). Out-of-range spans are clamped, never thrown.
 *
 * Owner: editor agent.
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
    this.starts = [];
    throw new Error('owner: editor agent');
  }

  /** Number of lines (a trailing `\n` opens an empty last line). */
  get lineCount(): number {
    throw new Error('owner: editor agent');
  }

  /** The 1-based line and UTF-16 column of `offset` (clamped to the text). */
  position(offset: number): { readonly line: number; readonly col: number } {
    void offset;
    throw new Error('owner: editor agent');
  }
}

/**
 * The editor range of an engine span: `len` 0 selects the token at the point
 * (to the end of the identifier, or one character), so a squiggle is always
 * visible; spans past the end of a line or the text are clamped.
 */
export function spanToRange(index: LineIndex, span: SourceSpan): SourceRange {
  void index;
  void span;
  throw new Error('owner: editor agent');
}

/** The engine span of an editor range (for tests and "copy location"). */
export function rangeToSpan(index: LineIndex, range: SourceRange): SourceSpan {
  void index;
  void range;
  throw new Error('owner: editor agent');
}
