import { useSyncExternalStore } from 'react';

import { STATE_GLYPHS } from '../glyphs';
import { visuallyHidden } from '../recipes.css';
import { Button } from './Button';
import * as css from './toast.css';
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
}

/** The toast stack: bottom-right, max 3, paused while hovered or focused (07 §21.1). */
export function ToastRegion({ queue, inline = false }: ToastRegionProps) {
  const toasts: readonly ToastModel[] = useSyncExternalStore(queue.subscribe, queue.visible, queue.visible);
  return (
    <section
      aria-label="Notifications"
      className={cx(css.region, inline && css.regionInline)}
      onPointerEnter={() => {
        queue.setPaused(true);
      }}
      onPointerLeave={() => {
        queue.setPaused(false);
      }}
      onFocus={() => {
        queue.setPaused(true);
      }}
      onBlur={() => {
        queue.setPaused(false);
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
