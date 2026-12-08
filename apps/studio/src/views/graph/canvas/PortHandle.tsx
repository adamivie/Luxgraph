/**
 * A port handle: shape + port colour from `portLook` (07 §8.3), a glow ring
 * when connected, drop-class highlight while a wire is dragged (solid ring /
 * ring + converter glyph / dashed ring / dimmed, 07 §8.4). A button with the
 * accessible name "{port} {direction}, {type}[, connected to {node}]"; Enter
 * starts a keyboard wire (B2 doc §8).
 *
 * Owner: canvas agent.
 */

import { type ReactElement } from 'react';

import { type DropClass, type PortKeyDoc, type PortLook } from '@/model';

export interface PortHandleProps {
  readonly nodeId: string;
  readonly port: PortKeyDoc;
  readonly label: string;
  readonly look: PortLook;
  readonly connected: boolean;
  /** Drop class while a compatible wire is dragged (null when not dragging). */
  readonly drop: DropClass | null;
}

export function PortHandle(_props: PortHandleProps): ReactElement {
  throw new Error('owner: canvas agent');
}
