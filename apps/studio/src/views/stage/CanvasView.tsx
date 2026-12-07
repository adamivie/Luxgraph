/**
 * Canvas view (07 §9.1, §9.7): the 2D uv space of a canvas with member
 * pixels overlaid (LXPG `uv` section), seam lines, the auto-bounds
 * rectangle with handles (drag → `Set` bounds to Fixed), projection kind,
 * resolution and "Fit to members" (`FitCanvasToMembers`).
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export interface CanvasViewProps {
  readonly canvas: string;
}

export function CanvasView(_props: CanvasViewProps): ReactNode {
  throw new Error('owner: stage agent');
}
