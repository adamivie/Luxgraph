/**
 * Placement of floating surfaces (popovers, tooltips) next to an anchor,
 * flipping to the opposite side and clamping into the viewport. Pure.
 */

export type Side = 'top' | 'bottom';
export type Align = 'start' | 'center' | 'end';

export interface Box {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
}

export interface Placement {
  readonly left: number;
  readonly top: number;
  readonly side: Side;
}

export interface PlaceOptions {
  readonly side: Side;
  readonly align: Align;
  /** Gap between anchor and floating box. */
  readonly offset: number;
  /** Minimum distance from the viewport edges. */
  readonly margin: number;
}

export function placeFloating(
  anchor: Box,
  floating: { readonly width: number; readonly height: number },
  viewport: { readonly width: number; readonly height: number },
  { side, align, offset, margin }: PlaceOptions,
): Placement {
  const above = anchor.top - offset - floating.height;
  const below = anchor.top + anchor.height + offset;
  const fitsAbove = above >= margin;
  const fitsBelow = below + floating.height <= viewport.height - margin;
  const chosen: Side =
    side === 'top' ? (fitsAbove || !fitsBelow ? 'top' : 'bottom') : fitsBelow || !fitsAbove ? 'bottom' : 'top';
  const top = chosen === 'top' ? above : below;

  let left: number;
  switch (align) {
    case 'start':
      left = anchor.left;
      break;
    case 'center':
      left = anchor.left + anchor.width / 2 - floating.width / 2;
      break;
    case 'end':
      left = anchor.left + anchor.width - floating.width;
      break;
  }
  const maxLeft = Math.max(margin, viewport.width - margin - floating.width);
  left = Math.min(Math.max(left, margin), maxLeft);
  const maxTop = Math.max(margin, viewport.height - margin - floating.height);
  return { left: Math.round(left), top: Math.round(Math.min(Math.max(top, margin), maxTop)), side: chosen };
}
