import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef } from 'react';
import { createPortal } from 'react-dom';

import { glassFloating } from '../recipes.css';
import { cx } from '../widgets/types';
import { notifyFloatingChanged, registerFloating } from './floatingLayers';
import * as css from './glass.css';
import { observeResize } from './observeResize';
import { type Align, placeFloating, type Side } from './position';

export type PopoverCloseReason = 'escape' | 'outside';

export interface GlassPopoverProps {
  readonly open: boolean;
  readonly onClose: (reason: PopoverCloseReason) => void;
  /** Element the popover is attached to (focus returns there on close). */
  readonly anchorRef: RefObject<HTMLElement | null>;
  /** Accessible name. */
  readonly label: string;
  readonly role?: 'dialog' | 'menu' | 'listbox';
  readonly side?: Side;
  readonly align?: Align;
  readonly children: ReactNode;
  readonly className?: string;
}

const FOCUSABLE =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/**
 * Floating black-glass surface, elevation 3 (07 §7.2 `GlassPopover`): popovers,
 * menus, sheets. Portalled to `body`, placed next to its anchor (flipping to
 * stay on screen), enters with the 160 ms `easing.enter` animation; Escape or
 * a press outside closes it and focus returns to the anchor.
 */
export function GlassPopover({
  open,
  onClose,
  anchorRef,
  label,
  role = 'dialog',
  side = 'bottom',
  align = 'start',
  children,
  className,
}: GlassPopoverProps) {
  const layer = useRef<HTMLDivElement>(null);
  const latestClose = useRef(onClose);
  useLayoutEffect(() => {
    latestClose.current = onClose;
  });

  // Placement (DOM writes only) and repositioning on scroll/resize.
  useLayoutEffect(() => {
    const el = layer.current;
    const anchor = anchorRef.current;
    if (!open || el === null || anchor === null) return undefined;
    const place = (): void => {
      const r = anchor.getBoundingClientRect();
      const p = placeFloating(
        { left: r.left, top: r.top, width: r.width, height: r.height },
        { width: el.offsetWidth, height: el.offsetHeight },
        { width: window.innerWidth, height: window.innerHeight },
        { side, align, offset: 6, margin: 8 },
      );
      el.style.left = `${String(p.left)}px`;
      el.style.top = `${String(p.top)}px`;
      el.dataset['side'] = p.side;
      el.style.visibility = 'visible';
      // Toasts keep clear of open popovers (floatingLayers.ts): tell them it moved.
      notifyFloatingChanged();
    };
    place();
    const unregister = registerFloating(el);
    const stopResize = observeResize(el, notifyFloatingChanged);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
      stopResize();
      unregister();
    };
  }, [open, anchorRef, side, align]);

  // Focus in on open, back to the anchor on close.
  useEffect(() => {
    const el = layer.current;
    if (!open || el === null) return undefined;
    const anchor = anchorRef.current;
    const first = el.querySelector<HTMLElement>(FOCUSABLE);
    (first ?? el).focus({ preventScroll: true });
    return () => {
      if (anchor !== null && (el.contains(document.activeElement) || document.activeElement === document.body)) {
        anchor.focus({ preventScroll: true });
      }
    };
  }, [open, anchorRef]);

  // Escape and outside presses close.
  useEffect(() => {
    if (!open) return undefined;
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        latestClose.current('escape');
      }
    };
    const onDown = (e: PointerEvent): void => {
      const target = e.target;
      if (!(target instanceof Node)) return;
      if (layer.current?.contains(target) === true || anchorRef.current?.contains(target) === true) return;
      latestClose.current('outside');
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('pointerdown', onDown, true);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('pointerdown', onDown, true);
    };
  }, [open, anchorRef]);

  if (!open) return null;
  return createPortal(
    <div
      ref={layer}
      role={role}
      aria-label={label}
      aria-modal={role === 'dialog' ? false : undefined}
      tabIndex={-1}
      className={cx(css.popoverLayer, glassFloating, css.popoverBody, className)}
      style={{ visibility: 'hidden', left: 0, top: 0 }}
      data-elevation="floating"
    >
      {children}
    </div>,
    document.body,
  );
}
