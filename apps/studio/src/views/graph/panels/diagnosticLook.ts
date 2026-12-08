/**
 * Severity glyphs and labels of graph diagnostics (07 §21.4, §7.8: never by
 * colour alone), the fault codes drawn with their own glyph, and the
 * validation of engine quick-fix commands before they are sent.
 *
 * Owner: panels agent.
 */

import { STATE_GLYPHS } from '@/design';
import { type GraphDiagnosticInfo, type GraphQuickFix } from '@/model';
import { type Command } from '@/net';

export type DiagSeverity = GraphDiagnosticInfo['diagnostic']['severity'];

export const SEVERITY_GLYPH: Readonly<Record<DiagSeverity, string>> = {
  Error: STATE_GLYPHS.error,
  Warning: STATE_GLYPHS.warn,
  Info: STATE_GLYPHS.info,
};

export const SEVERITY_LABEL: Readonly<Record<DiagSeverity, string>> = {
  Error: 'error',
  Warning: 'warning',
  Info: 'info',
};

/** Runtime faults (quarantined node, 02 §19): shown with the fault glyph. */
export const FAULT_CODES: ReadonlySet<string> = new Set(['W0702']);
export const FAULT_GLYPH = '⚡';

const RANK: Readonly<Record<DiagSeverity, number>> = { Error: 0, Warning: 1, Info: 2 };

/** The most severe of a list (null when empty). */
export function worstSeverity(list: readonly GraphDiagnosticInfo[]): DiagSeverity | null {
  let worst: DiagSeverity | null = null;
  for (const d of list) {
    const s = d.diagnostic.severity;
    if (worst === null || RANK[s] < RANK[worst]) worst = s;
  }
  return worst;
}

/** The fix's commands when every one is a `Command` envelope item (`{kind, args}`), else null. */
export function fixCommands(fix: GraphQuickFix): readonly Command[] | null {
  const out: Command[] = [];
  for (const c of fix.commands) {
    if (typeof c !== 'object' || c === null || Array.isArray(c)) return null;
    if (typeof (c as { readonly kind?: unknown }).kind !== 'string') return null;
    out.push(c as Command);
  }
  return out.length === 0 ? null : out;
}
