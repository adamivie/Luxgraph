/**
 * Diagnostics gutter (07 §8.1 `DiagnosticsGutter`, §21.4): errors and
 * warnings of the graph (`graph.diagnostics` + `diag`) with severity glyphs,
 * code and message; click = select + frame the target node/edge; each
 * quick-fix is a button that applies its command batch as one envelope.
 * Collapsible; the count shows in the breadcrumb bar.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type GraphTarget } from '@/model';

import { type NodeDiagnostics } from '../graphContext';

export interface DiagnosticsGutterProps {
  readonly target: GraphTarget;
  readonly diagnostics: NodeDiagnostics;
}

export function DiagnosticsGutter(_props: DiagnosticsGutterProps): ReactElement {
  throw new Error('owner: panels agent');
}
