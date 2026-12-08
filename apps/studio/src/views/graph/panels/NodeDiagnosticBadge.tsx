/**
 * Inline diagnostics on a node card (07 §21.4): a severity glyph chip in the
 * header (✕ error, ▲ warning; count when > 1) whose tooltip lists the
 * messages; Enter/click opens the quick-fix menu (`QuickFixMenu`). Faults
 * (`W0702`, quarantined) use the same chip with their own glyph.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type GraphDiagnosticInfo } from '@/model';

export interface NodeDiagnosticBadgeProps {
  readonly nodeLabel: string;
  readonly diagnostics: readonly GraphDiagnosticInfo[];
}

export function NodeDiagnosticBadge(_props: NodeDiagnosticBadgeProps): ReactElement | null {
  throw new Error('owner: panels agent');
}
