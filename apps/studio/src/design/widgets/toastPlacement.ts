import { type FloatingRect } from '../glass/floatingLayers';

/** Viewport or element size in pixels. */
export interface Size {
  readonly width: number;
  readonly height: number;
}

/** Distances of the toast stack's right and bottom edges from the viewport's. */
export interface ToastInsets {
  readonly right: number;
  readonly bottom: number;
}

/** Where the stack goes: at these insets, or held back until the covering layer closes. */
export type ToastPlacement =
  | { readonly kind: 'placed'; readonly right: number; readonly bottom: number; readonly moved: boolean }
  | { readonly kind: 'deferred' };

/** Space kept between the stack and a popover, and to the viewport edges. */
export const TOAST_GAP = 8;

function rectAt(viewport: Size, size: Size, at: ToastInsets): FloatingRect {
  const right = viewport.width - at.right;
  const bottom = viewport.height - at.bottom;
  return { left: right - size.width, top: bottom - size.height, right, bottom };
}

function intersects(a: FloatingRect, b: FloatingRect): boolean {
  return a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
}

/**
 * Places the toast stack (07 §21.1: bottom-right, above the status bar) so it
 * never covers an open popover (C1 polish). Tried in order:
 *
 * 1. the home position (`home`);
 * 2. left of the popovers it would cover, on the same baseline;
 * 3. above them, on the same right edge;
 *
 * and the first that fits on screen and covers no popover wins. When none
 * does, the stack is held back (`deferred`) until the popover closes, so the
 * user never loses the popover they opened to a toast.
 */
export function placeToasts(
  viewport: Size,
  size: Size,
  home: ToastInsets,
  popovers: readonly FloatingRect[],
): ToastPlacement {
  if (size.width <= 0 || size.height <= 0) return { kind: 'placed', ...home, moved: false };
  const homeRect = rectAt(viewport, size, home);
  const covered = popovers.filter((p) => intersects(homeRect, p));
  if (covered.length === 0) return { kind: 'placed', ...home, moved: false };

  const candidates: ToastInsets[] = [];
  // Left of all the covered popovers together, then left of each one.
  const minLeft = Math.min(...covered.map((p) => p.left));
  candidates.push({ right: viewport.width - minLeft + TOAST_GAP, bottom: home.bottom });
  for (const p of covered) candidates.push({ right: viewport.width - p.left + TOAST_GAP, bottom: home.bottom });
  // Above all of them, then above each one.
  const minTop = Math.min(...covered.map((p) => p.top));
  candidates.push({ right: home.right, bottom: viewport.height - minTop + TOAST_GAP });
  for (const p of covered) candidates.push({ right: home.right, bottom: viewport.height - p.top + TOAST_GAP });

  for (const at of candidates) {
    const r = rectAt(viewport, size, at);
    const onScreen = r.left >= TOAST_GAP && r.top >= TOAST_GAP;
    if (onScreen && !popovers.some((p) => intersects(r, p))) return { kind: 'placed', ...at, moved: true };
  }
  return { kind: 'deferred' };
}

/** Home insets that put the stack above `anchor` (the status bar), right edges aligned. */
export function insetsAbove(viewport: Size, anchor: FloatingRect, inset: number): ToastInsets {
  return {
    right: Math.max(TOAST_GAP, viewport.width - anchor.right + inset),
    bottom: Math.max(TOAST_GAP, viewport.height - anchor.top + TOAST_GAP),
  };
}
