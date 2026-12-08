/**
 * Engine diagnostics in the editor (07 §8.11, §21.4): squiggles at the exact
 * UTF-16 range (`spanToRange`), gutter markers by severity with a glyph (not
 * colour alone), hover tooltips with code + message, `Ctrl/Cmd+.`-free
 * keyboard path (F8 / Shift+F8 next/previous problem, `openLintPanel`
 * disabled in favour of `ShaderProblems`). Diagnostics are pushed with
 * `setDiagnostics` (no CodeMirror linter polling): the reflect scheduler owns
 * timing. Diagnostics of a stale text are never shown (mapped through edits
 * until the next reflect answers).
 *
 * Owner: editor agent.
 */

import { type Diagnostic as CmDiagnostic } from '@codemirror/lint';
import { type Extension } from '@codemirror/state';

import { type Diagnostic } from '@/gen/proto';
import { type LineIndex } from '@/model';

/** Engine diagnostics → CodeMirror diagnostics (spanless ones attach to line 1, point). */
export function toCmDiagnostics(index: LineIndex, diagnostics: readonly Diagnostic[]): readonly CmDiagnostic[] {
  void index;
  void diagnostics;
  throw new Error('owner: editor agent');
}

/** The lint extension (gutter, tooltips, F8 navigation). */
export function shaderLint(): Extension {
  throw new Error('owner: editor agent');
}
