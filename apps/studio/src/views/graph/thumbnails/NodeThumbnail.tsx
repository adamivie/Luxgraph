/**
 * The live thumbnail slot of a node card (07 §8.6, VD-5): a `<canvas>`
 * (bitmaprenderer) showing the bloomed tap image from the `ThumbnailCache`,
 * redrawn imperatively on cache updates (not via React props, 07 §8.1); a
 * paused tap shows the last bitmap greyed 30 % with the paused glyph; scalar
 * outputs show a swatch / sparkline from the scalar tap or the `values`
 * stream. `role="img"` with "{node} preview[, paused]".
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type EntityId } from '@/model';

export interface NodeThumbnailProps {
  readonly node: EntityId;
  readonly label: string;
  readonly w: number;
  readonly h: number;
  readonly kind: 'thumb' | 'scalar';
}

export function NodeThumbnail(_props: NodeThumbnailProps): ReactElement {
  throw new Error('owner: panels agent');
}
