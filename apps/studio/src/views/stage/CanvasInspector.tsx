/**
 * Canvas inspector + canvases dock panel (07 §9.7, 03 §10): list with slot
 * order (drag → `canvas_order`), add/remove, members (selection builder),
 * projection, bounds, resolution, aspect, filter, footprint, edge; compiled
 * info from `stage.canvases` (resolution, members, invalid projections).
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

import { type SelRef } from '@/shell';
export interface CanvasInspectorProps {
  readonly selection: SelRef;
}

export function CanvasInspector(_props: CanvasInspectorProps): ReactNode {
  throw new Error('owner: stage agent');
}
