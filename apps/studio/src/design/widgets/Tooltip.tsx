import { type ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { placeFloating, type Side } from '../glass/position';
import { tokens } from '../tokens';
import * as css from './tooltip.css';

export interface TooltipProps {
  readonly content: ReactNode;
  /** Shortcut shown after the text, mono (07 §6.4 actions show their keys). */
  readonly shortcut?: string;
  readonly side?: Side;
  /** The trigger: a single focusable element; it gets `aria-describedby` while the tooltip shows. */
  readonly children: ReactNode;
  /** Show immediately and keep shown (design page, visual goldens). */
  readonly forceOpen?: boolean;
  /** Hover delay; default `timing.tooltipDelayMs`. Keyboard focus shows it at once. */
  readonly delayMs?: number;
}

/** Grace period to move the pointer from the trigger onto the tooltip (WCAG 1.4.13 hoverable). */
const LEAVE_GRACE_MS = 120;

/**
 * Tooltip (role `tooltip`, `aria-describedby` on the trigger): appears after a
 * hover delay or at once on keyboard focus, stays while the pointer is over
 * trigger or tooltip, Escape dismisses (WCAG 1.4.13). Floating solid glass with
 * no backdrop blur of its own (blur budget, 07 §7.2).
 *
 * The trigger is wrapped in a `display: contents` span, so layout is
 * unaffected; events bubble to it and the description is linked to the
 * trigger element imperatively.
 */
export function Tooltip({ content, shortcut, side = 'top', children, forceOpen = false, delayMs }: TooltipProps) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const wrapper = useRef<HTMLSpanElement>(null);
  const tip = useRef<HTMLDivElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const shown = open || forceOpen;
  const delay = delayMs ?? tokens.timing.tooltipDelayMs;

  const clear = (): void => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  };
  const schedule = (next: boolean, ms: number): void => {
    clear();
    if (ms <= 0) setOpen(next);
    else
      timer.current = setTimeout(() => {
        setOpen(next);
      }, ms);
  };
  useEffect(
    () => () => {
      if (timer.current !== null) clearTimeout(timer.current);
    },
    [],
  );

  // Escape dismisses while shown.
  useEffect(() => {
    if (!shown) return undefined;
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') setOpen(false);
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
    };
  }, [shown]);

  // Link the description to the trigger and place the tooltip (DOM writes only).
  useLayoutEffect(() => {
    const trigger = wrapper.current?.firstElementChild;
    const t = tip.current;
    if (!shown || !(trigger instanceof HTMLElement) || t === null) return undefined;
    const before = trigger.getAttribute('aria-describedby');
    trigger.setAttribute('aria-describedby', before === null ? id : `${before} ${id}`);
    const place = (): void => {
      const r = trigger.getBoundingClientRect();
      if (r.bottom < 0 || r.top > window.innerHeight) {
        t.style.visibility = 'hidden'; // trigger scrolled away: do not pin the tooltip to the edge
        return;
      }
      const p = placeFloating(
        { left: r.left, top: r.top, width: r.width, height: r.height },
        { width: t.offsetWidth, height: t.offsetHeight },
        { width: window.innerWidth, height: window.innerHeight },
        { side, align: 'center', offset: 8, margin: 8 },
      );
      t.style.left = `${String(p.left)}px`;
      t.style.top = `${String(p.top)}px`;
      t.style.visibility = 'visible';
    };
    place();
    // The tooltip is fixed-position: follow the trigger when anything scrolls or the window resizes.
    window.addEventListener('scroll', place, true);
    window.addEventListener('resize', place);
    return () => {
      window.removeEventListener('scroll', place, true);
      window.removeEventListener('resize', place);
      if (before === null) trigger.removeAttribute('aria-describedby');
      else trigger.setAttribute('aria-describedby', before);
    };
  }, [shown, side, content, id]);

  return (
    <>
      <span
        ref={wrapper}
        style={{ display: 'contents' }}
        onPointerEnter={() => {
          schedule(true, delay);
        }}
        onPointerLeave={() => {
          schedule(false, LEAVE_GRACE_MS);
        }}
        onFocus={(e) => {
          if (e.target instanceof Element && e.target.matches(':focus-visible')) schedule(true, 0);
        }}
        onBlur={() => {
          schedule(false, 0);
        }}
      >
        {children}
      </span>
      {shown &&
        createPortal(
          <div
            ref={tip}
            id={id}
            role="tooltip"
            className={css.tooltip}
            style={{ visibility: 'hidden', left: 0, top: 0 }}
            onPointerEnter={clear}
            onPointerLeave={() => {
              schedule(false, LEAVE_GRACE_MS);
            }}
          >
            {content}
            {shortcut !== undefined && <kbd className={css.shortcut}>{shortcut}</kbd>}
          </div>,
          document.body,
        )}
    </>
  );
}
