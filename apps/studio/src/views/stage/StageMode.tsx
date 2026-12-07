/**
 * Stage mode main view (07 §6.2, §9): the 3D/ortho/canvas viewport with the
 * floating tool and view toolbars, the address readout bar (09 C.4), the
 * selection builder strip, and the stage dock panels (props list, canvases,
 * groups). Owns the stage UI store and the viewport host; registers the stage
 * actions while mounted.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export function StageMode(): ReactNode {
  throw new Error('owner: stage agent');
}
