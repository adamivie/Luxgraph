/**
 * Matrix wiring visualizer (07 §9.5, 09 C.4 wiring pictures): wire path
 * through pixels in wire order with arrowheads, green IN / red END markers,
 * strand/string boundaries in alternating colours, hidden nodes hollow, null
 * pixels as grey ticks, node numbers (1-based) when zoomed in > 20 px/node,
 * and the walk scrubber (drives the walk highlight and, in Output, the
 * `single_node` test pattern).
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export interface WiringOverlayProps {
  readonly prop: string;
}

export function WiringOverlay(_props: WiringOverlayProps): ReactNode {
  throw new Error('owner: stage agent');
}
