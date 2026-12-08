/**
 * Severity glyphs, words and ordering of shader diagnostics, shared by the
 * editor's lint layer and the problems list (no CodeMirror import, so the
 * panel's main chunk stays free of the editor).
 */

import { type Diagnostic, type Severity } from '@/gen/proto';

/** Severity glyphs shared by the gutter, tooltips and the problems list (never colour alone). */
export const SEVERITY_GLYPH: Readonly<Record<Severity, string>> = {
  Error: '✕',
  Warning: '▲',
  Info: 'ℹ',
};

export const SEVERITY_WORD: Readonly<Record<Severity, string>> = {
  Error: 'Error',
  Warning: 'Warning',
  Info: 'Note',
};

export const SEVERITY_RANK: Readonly<Record<Severity, number>> = { Error: 0, Warning: 1, Info: 2 };

/** Diagnostics ordered errors first, then by position (spanless last within a severity). */
export function sortDiagnostics(diagnostics: readonly Diagnostic[]): readonly Diagnostic[] {
  return [...diagnostics].sort((a, b) => {
    const s = SEVERITY_RANK[a.severity] - SEVERITY_RANK[b.severity];
    if (s !== 0) return s;
    const la = a.span?.line ?? Number.MAX_SAFE_INTEGER;
    const lb = b.span?.line ?? Number.MAX_SAFE_INTEGER;
    if (la !== lb) return la - lb;
    return (a.span?.col ?? 0) - (b.span?.col ?? 0);
  });
}
