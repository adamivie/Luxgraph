/**
 * Preview PiP (07 §6.1): the stage preview following the user across modes
 * (except Stage), 3D on tier ≥ 2 or the 2D raster otherwise; detachable in
 * the desktop shell later.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export interface PreviewPipProps {
  readonly placement: 'dock' | 'floating';
}

export function PreviewPip(_props: PreviewPipProps): ReactNode {
  throw new Error('owner: stage agent');
}
