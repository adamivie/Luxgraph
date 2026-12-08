import { type RefObject, useLayoutEffect, useRef } from 'react';

import { type Align, placeFloating, type Side } from '../glass/position';

export interface AnchoredLayerOptions {
  readonly side?: Side;
  readonly align?: Align;
  /** Make the layer at least as wide as its anchor (listboxes under a trigger). */
  readonly matchWidth?: boolean;
  /** Called on a press outside both the anchor and the layer. */
  readonly onOutside?: () => void;
}

/**
 * Places a portalled floating layer next to its anchor (flipping to stay on
 * screen), keeps it there on scroll/resize, and reports presses outside
 * anchor and layer. Unlike `GlassPopover` it never moves focus, so a
 * combobox keeps focus on its own input (WAI-ARIA combobox pattern).
 */
export function useAnchoredLayer(
  open: boolean,
  anchorRef: RefObject<HTMLElement | null>,
  layerRef: RefObject<HTMLElement | null>,
  { side = 'bottom', align = 'start', matchWidth = false, onOutside }: AnchoredLayerOptions = {},
): void {
  const outside = useRef(onOutside);
  useLayoutEffect(() => {
    outside.current = onOutside;
  });

  useLayoutEffect(() => {
    const el = layerRef.current;
    const anchor = anchorRef.current;
    if (!open || el === null || anchor === null) return undefined;
    const place = (): void => {
      const r = anchor.getBoundingClientRect();
      if (matchWidth) el.style.minWidth = `${String(Math.round(r.width))}px`;
      const p = placeFloating(
        { left: r.left, top: r.top, width: r.width, height: r.height },
        { width: el.offsetWidth, height: el.offsetHeight },
        { width: window.innerWidth, height: window.innerHeight },
        { side, align, offset: 4, margin: 8 },
      );
      el.style.left = `${String(p.left)}px`;
      el.style.top = `${String(p.top)}px`;
      el.dataset['side'] = p.side;
      el.style.visibility = 'visible';
    };
    place();
    const onDown = (e: PointerEvent): void => {
      const t = e.target;
      if (!(t instanceof Node)) return;
      if (el.contains(t) || anchor.contains(t)) return;
      outside.current?.();
    };
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    document.addEventListener('pointerdown', onDown, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
      document.removeEventListener('pointerdown', onDown, true);
    };
  }, [open, anchorRef, layerRef, side, align, matchWidth]);
}
