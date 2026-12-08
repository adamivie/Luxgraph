/**
 * Edge mini-inspector (07 §8.4): opened from a converter glyph or an edge
 * selection; shows source → destination with resolved types, the converter
 * chain (glyph, label, node type) or the drop class, the latency badge, and
 * "Materialize" (replaces the auto conversion by explicit converter nodes:
 * `add_node` per chain step + `connect`s, one envelope). Disconnect button.
 * `EdgeConversionParams` editing waits for the engine's edge `conv` field
 * (not in M1, B2 doc §3.6).
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type EdgeDoc, type GraphTarget } from '@/model';

export interface EdgeInspectorProps {
  readonly target: GraphTarget;
  readonly edge: EdgeDoc;
  readonly onClose: () => void;
}

export function EdgeInspector(_props: EdgeInspectorProps): ReactElement {
  throw new Error('owner: panels agent');
}
