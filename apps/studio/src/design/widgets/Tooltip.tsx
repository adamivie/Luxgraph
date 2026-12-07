import {
  cloneElement,
  type FocusEvent as ReactFocusEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactElement,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import { createPortal } from 'react-dom';

import { placeFloating, type Side } from '../glass/position';
import { tokens } from '../tokens';
import * as css from './tooltip.css';

/** Props the trigger element must accept (any DOM element or forwarding component). */
interface TriggerProps {
  readonly 'aria-describedby'?: string | undefined;
  readonly onPointerEnter?: ((e: ReactPointerEvent<HTMLElement>) => void) | undefined;
  readonly onPointerLeave?: ((e: ReactPointerEvent<HTMLElement>) => void) | undefined;
  readonly onFocus?: ((e: ReactFocusEvent<HTMLElement>) => void) | undefined;
  readonly onBlur?: ((e: ReactFocusEvent<HTMLElement>) => void) | undefined;
}

export interface TooltipProps {
  readonly content: ReactNode;
  /** Shortcut shown after the text, mono (07 §6.4 actions show their keys). */
  readonly shortcut?: string;
  readonly side?: Side;
  /** The trigger; it receives `aria-describedby` and the hover/focus handlers. */
  readonly children: ReactElement<TriggerProps>;
  /** Show immediately and keep shown (design page, visual goldens). */
  readonly forceOpen?: boolean;
  /** Hover delay; default `timing.tooltipDelayMs`. Keyboard focus shows it at once. */
  readonly delayMs?: number;
}

/** Grace period to move the pointer from the trigger onto the tooltip (WCAG 1.4.13 hoverable). */
const LEAVE_GRACE_MS = 120;

/**
 * Tooltip (role `tooltip`, `aria-describedby`): appears after a hover delay or
 * at once on keyboard focus, stays while the pointer is over trigger or
 * tooltip, Escape dismisses (WCAG 1.4.13). Floating solid glass, no backdrop
 * blur of its own (blur budget, 07 §7.2).
 */
export function Tooltip({ content, shortcut, side = 'top', children, forceOpen = false, delayMs }: TooltipProps) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);
  const anchor = useRef<HTMLElement | null>(null);
  const tip = useRef<HTMLDivElement>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const shown = open || forceOpen;

  const clear = (): void => {
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = null;
  };
  const show = (delay: number): void => {
    clear();
    if (delay <= 0) setOpen(true);
    else
      timer.current = setTimeout(() => {
        setOpen(true);
      }, delay);
  };
  const hide = (delay = 0): void => {
    clear();
    if (delay <= 0) setOpen(false);
    else
      timer.current = setTimeout(() => {
        setOpen(false);
      }, delay);
  };
  useEffect(() => clear, []);

  useEffect(() => {
    if (!shown) return undefined;
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === 'Escape') hide();
    };
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('keydown', onKey);
    };
  }, [shown]);

  useLayoutEffect(() => {
    if (!shown) {
      setPos(null);
      return;
    }
    // A forced tooltip may never have seen a pointer/focus event: find its trigger by the describedby link.
    const a =
      anchor.current ?? document.querySelector<HTMLElement>(`[aria-describedby~="${CSS.escape(id)}"]`);
    const t = tip.current;
    if (a === null || t === null) return;
    const r = a.getBoundingClientRect();
    const p = placeFloating(
      { left: r.left, top: r.top, width: r.width, height: r.height },
      { width: t.offsetWidth, height: t.offsetHeight },
      { width: window.innerWidth, height: window.innerHeight },
      { side, align: 'center', offset: 8, margin: 8 },
    );
    setPos({ left: p.left, top: p.top });
  }, [shown, side, content]);

  const trigger = cloneElement(children, {
    'aria-describedby': [children.props['aria-describedby'], shown ? id : undefined].filter(Boolean).join(' ') || undefined,
    onPointerEnter: (e: ReactPointerEvent<HTMLElement>) => {
      children.props.onPointerEnter?.(e);
      anchor.current = e.currentTarget;
      show(delayMs ?? tokens.timing.tooltipDelayMs);
    },
    onPointerLeave: (e: ReactPointerEvent<HTMLElement>) => {
      children.props.onPointerLeave?.(e);
      hide(LEAVE_GRACE_MS);
    },
    onFocus: (e: ReactFocusEvent<HTMLElement>) => {
      children.props.onFocus?.(e);
      anchor.current = e.currentTarget;
      if (e.currentTarget.matches(':focus-visible')) show(0);
    },
    onBlur: (e: ReactFocusEvent<HTMLElement>) => {
      children.props.onBlur?.(e);
      hide();
    },
  } as Partial<TriggerProps>);

  return (
    <>
      {trigger}
      {shown &&
        createPortal(
          <div
            ref={tip}
            id={id}
            role="tooltip"
            className={css.tooltip}
            style={pos === null ? { visibility: 'hidden', left: 0, top: 0 } : { left: pos.left, top: pos.top }}
            onPointerEnter={clear}
            onPointerLeave={() => {
              hide(LEAVE_GRACE_MS);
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
