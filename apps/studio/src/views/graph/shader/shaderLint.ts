/**
 * Engine diagnostics in the editor (07 §8.11, §21.4): squiggles at the exact
 * UTF-16 range (`spanToRange`), gutter markers by severity with a glyph (not
 * colour alone), hover tooltips with code + message, F8 / Shift+F8 for the
 * next / previous problem (the lint panel is replaced by `ShaderProblems`).
 * Diagnostics are pushed with `setDiagnostics` (no CodeMirror linter
 * polling): the reflect scheduler owns timing. CodeMirror maps pushed
 * diagnostics through edits until the next reflect answers.
 */

import { type Diagnostic as CmDiagnostic, lintGutter, nextDiagnostic, previousDiagnostic } from '@codemirror/lint';
import { type Extension, Prec } from '@codemirror/state';
import { keymap } from '@codemirror/view';

import { type Diagnostic, type Severity } from '@/gen/proto';
import { type LineIndex, spanToRange } from '@/model';

import { SEVERITY_GLYPH, SEVERITY_WORD, sortDiagnostics } from './diagnosticOrder';

const SEVERITY: Readonly<Record<Severity, CmDiagnostic['severity']>> = {
  Error: 'error',
  Warning: 'warning',
  Info: 'info',
};

function renderMessage(d: Diagnostic): () => Node {
  return () => {
    const root = document.createElement('span');
    const glyph = document.createElement('span');
    glyph.className = 'lux-diag-glyph';
    glyph.setAttribute('aria-hidden', 'true');
    glyph.textContent = SEVERITY_GLYPH[d.severity];
    const word = document.createElement('span');
    word.className = 'lux-diag-word';
    word.textContent = `${SEVERITY_WORD[d.severity]} `;
    const code = document.createElement('span');
    code.className = 'lux-diag-code';
    code.textContent = d.code;
    root.append(glyph, word, code, document.createTextNode(` ${d.message}`));
    return root;
  };
}

/** Engine diagnostics → CodeMirror diagnostics (spanless ones attach to line 1, point). */
export function toCmDiagnostics(index: LineIndex, diagnostics: readonly Diagnostic[]): readonly CmDiagnostic[] {
  return sortDiagnostics(diagnostics).map((d) => {
    const { from, to } = spanToRange(index, d.span ?? { line: 1, col: 1, len: 0 });
    return {
      from,
      to,
      severity: SEVERITY[d.severity],
      source: d.code,
      message: `${d.code}: ${d.message}`,
      renderMessage: renderMessage(d),
    };
  });
}

/** The lint extension (gutter, tooltips, F8 navigation). */
export function shaderLint(): Extension {
  return [
    lintGutter({ hoverTime: 200 }),
    Prec.high(
      keymap.of([
        { key: 'F8', run: nextDiagnostic, preventDefault: true },
        { key: 'Shift-F8', run: previousDiagnostic, preventDefault: true },
      ]),
    ),
  ];
}
