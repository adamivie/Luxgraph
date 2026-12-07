/**
 * The viewport canvas (07 §10): creates the viewport host (worker or main
 * thread), forwards pointer input, wires the preview data hook, routes picks
 * to selection / click-to-address, draws DOM overlays (gizmo handles, labels,
 * readout anchors) and the corner badges (effective stream params, stale,
 * blackout/freeze, "Preview restarting"). Accessible: focusable region with
 * a text alternative listing the visible props and the selection.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export interface StageViewportProps {
  readonly label: string;
  /** Split view pane index (07 §9.1 2×2). */
  readonly pane?: 0 | 1 | 2 | 3;
}

export function StageViewport(_props: StageViewportProps): ReactNode {
  throw new Error('owner: stage agent');
}
