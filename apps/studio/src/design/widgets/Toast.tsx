import { type RefObject, useCallback, useLayoutEffect, useRef, useSyncExternalStore } from 'react';

import { openFloatingRects, subscribeFloating } from '../glass/floatingLayers';
import { observeResize } from '../glass/observeResize';
import { STATE_GLYPHS } from '../glyphs';
import { visuallyHidden } from '../recipes.css';
import { Button } from './Button';
import * as css from './toast.css';
import { insetsAbove, placeToasts, type ToastInsets } from './toastPlacement';
import { type Severity, type Toast as ToastModel, type ToastAction, type ToastQueue } from './toastQueue';
import { cx } from './types';

const SEVERITY_LABEL: Record<Severity, string> = { info: 'Info', ok: 'Done', warn: 'Warning', error: 'Error' };

export interface ToastViewProps {
  readonly severity: Severity;
  readonly message: string;
  readonly count?: number;
  readonly action?: ToastAction | undefined;
  readonly onDismiss?: () => void;
}

/**
 * One toast (07 §21.1). Errors are `role="alert"`, everything else
 * `role="status"` (07 §22.1); severity is given by glyph and hidden label as
 * well as colour.
 */
export function ToastView({ severity, message, count = 1, action, onDismiss }: ToastViewProps) {
  return (
    <div
      role={severity === 'error' ? 'alert' : 'status'}
      className={cx(css.toast, css.severity)}
      data-severity={severity}
    >
      <span className={css.severityBar} aria-hidden="true" />
      <span className={css.glyph} aria-hidden="true">
        {STATE_GLYPHS[severity]}
      </span>
      <span className={css.message}>
        <span className={visuallyHidden}>{SEVERITY_LABEL[severity]}: </span>
        {message}
        {count > 1 && <span className={css.count}>×{count}</span>}
      </span>
      <span className={css.actions}>
        {action !== undefined && (
          <Button
            size="compact"
            onClick={() => {
              // Acting on a toast answers it: run the action, then take the toast away.
              action.run();
              onDismiss?.();
            }}
          >
            {action.label}
          </Button>
        )}
        {onDismiss !== undefined && (
          <Button size="compact" iconOnly aria-label="Dismiss" onClick={onDismiss}>
            ✕
          </Button>
        )}
      </span>
    </div>
  );
}

export interface ToastRegionProps {
  readonly queue: ToastQueue;
  /** Render in flow instead of fixed bottom-right (design page). */
  readonly inline?: boolean;
  /**
   * The stack sits just above this element (the status bar), right edges
   * aligned with `anchorInset` between them. Without it, 16 px from the
   * viewport's bottom-right corner.
   */
  readonly anchorRef?: RefObject<HTMLElement | null>;
  readonly anchorInset?: number;
}

const DEFAULT_INSETS: ToastInsets = { right: 16, bottom: 16 };

/**
 * The toast stack: bottom-right above the status bar, max 3, paused while
 * hovered or focused (07 §21.1). It keeps clear of open popovers: it moves
 * left of (or above) one it would cover, or waits, paused and hidden, until
 * the popover closes (`toastPlacement.ts`).
 */
export function ToastRegion({ queue, inline = false, anchorRef, anchorInset = 12 }: ToastRegionProps) {
  const toasts: readonly ToastModel[] = useSyncExternalStore(queue.subscribe, queue.visible, queue.visible);
  const region = useRef<HTMLElement>(null);
  const hovered = useRef(false);
  const deferred = useRef(false);
  const syncPaused = useCallback(() => {
    queue.setPaused(hovered.current || deferred.current);
  }, [queue]);

  // Placement: DOM writes only, on every change of the stack, the anchor or an open popover.
  useLayoutEffect(() => {
    const el = region.current;
    if (inline || el === null) return undefined;
    const layout = (): void => {
      const viewport = { width: window.innerWidth, height: window.innerHeight };
      const anchor = anchorRef?.current ?? null;
      const home =
        anchor === null ? DEFAULT_INSETS : insetsAbove(viewport, anchor.getBoundingClientRect(), anchorInset);
      const placed = placeToasts(
        viewport,
        { width: el.offsetWidth, height: el.offsetHeight },
        home,
        openFloatingRects(),
      );
      const wasDeferred = deferred.current;
      if (placed.kind === 'deferred') {
        deferred.current = true;
        el.dataset['placement'] = 'deferred';
        el.style.visibility = 'hidden';
      } else {
        deferred.current = false;
        el.dataset['placement'] = placed.moved ? 'beside-popover' : 'home';
        el.style.visibility = '';
        el.style.right = `${String(placed.right)}px`;
        el.style.bottom = `${String(placed.bottom)}px`;
        // An ancestor with a transform, filter or containment is the stack's containing block
        // instead of the viewport: shift by where it actually landed, so the insets hold on screen.
        const at = el.getBoundingClientRect();
        const dx = at.right - (viewport.width - placed.right);
        const dy = at.bottom - (viewport.height - placed.bottom);
        if (at.width > 0 && (Math.abs(dx) >= 0.5 || Math.abs(dy) >= 0.5)) {
          el.style.right = `${String(placed.right + dx)}px`;
          el.style.bottom = `${String(placed.bottom + dy)}px`;
        }
      }
      if (wasDeferred !== deferred.current) syncPaused();
    };
    layout();
    const stops = [subscribeFloating(layout), observeResize(el, layout)];
    const anchor = anchorRef?.current ?? null;
    if (anchor !== null) stops.push(observeResize(anchor, layout));
    window.addEventListener('resize', layout);
    // A containing block other than the viewport moves with scrolling.
    window.addEventListener('scroll', layout, { capture: true, passive: true });
    return () => {
      window.removeEventListener('resize', layout);
      window.removeEventListener('scroll', layout, { capture: true });
      for (const stop of stops) stop();
      if (deferred.current) {
        deferred.current = false;
        syncPaused();
      }
    };
  }, [inline, anchorRef, anchorInset, toasts, syncPaused]);

  const setHovered = (on: boolean): void => {
    hovered.current = on;
    syncPaused();
  };

  return (
    <section
      ref={region}
      aria-label="Notifications"
      className={cx(css.region, inline && css.regionInline)}
      data-placement={inline ? 'inline' : undefined}
      onPointerEnter={() => {
        setHovered(true);
      }}
      onPointerLeave={() => {
        setHovered(false);
      }}
      onFocus={() => {
        setHovered(true);
      }}
      onBlur={() => {
        setHovered(false);
      }}
    >
      {toasts.map((t) => (
        <ToastView
          key={t.id}
          severity={t.severity}
          message={t.message}
          count={t.count}
          action={t.action}
          onDismiss={() => {
            queue.dismiss(t.id);
          }}
        />
      ))}
    </section>
  );
}

export interface BannerProps {
  readonly severity: Severity;
  readonly message: string;
  readonly action?: ToastAction;
  readonly onDismiss?: () => void;
}

/** Full-width condition banner (07 §21.1: safe mode, disconnected, resyncing …). */
export function Banner({ severity, message, action, onDismiss }: BannerProps) {
  return (
    <div
      role={severity === 'error' ? 'alert' : 'status'}
      className={cx(css.banner, css.severity)}
      data-severity={severity}
    >
      <span className={css.severityBar} aria-hidden="true" />
      <span className={css.glyph} aria-hidden="true">
        {STATE_GLYPHS[severity]}
      </span>
      <span className={css.message}>
        <span className={visuallyHidden}>{SEVERITY_LABEL[severity]}: </span>
        {message}
      </span>
      <span className={css.actions}>
        {action !== undefined && (
          <Button
            size="compact"
            onClick={() => {
              // Acting on a toast answers it: run the action, then take the toast away.
              action.run();
              onDismiss?.();
            }}
          >
            {action.label}
          </Button>
        )}
        {onDismiss !== undefined && (
          <Button size="compact" iconOnly aria-label="Dismiss" onClick={onDismiss}>
            ✕
          </Button>
        )}
      </span>
    </div>
  );
}
