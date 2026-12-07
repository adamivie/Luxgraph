/**
 * Prop inspector (07 §9.3): model-specific forms for every M1 model (node
 * counts, strings/strands editor, start corner + wiring picture, hidden-node
 * ranges with "pick on stage", colour model, lights per node, bulb preview
 * size, tags, buffer style with live buffer-map preview, notes, lock); the
 * prop-first patch line "Output: Falcon F16 › Port 3 › Auto (U3.1 → U6.6)"
 * with a port picker (09 C.4). Geometry edits stream as gestures; topology
 * edits commit once. Multi-selection edits common fields in one envelope.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

import { type SelRef } from '@/shell';
export interface PropInspectorProps {
  readonly selection: SelRef;
}

export function PropInspector(_props: PropInspectorProps): ReactNode {
  throw new Error('owner: stage agent');
}
