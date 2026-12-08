import { type KeyboardEvent, type ReactNode, type RefObject, useEffect, useId, useLayoutEffect, useRef } from 'react';
import { createPortal } from 'react-dom';

import * as css from './dialog.css';

const FOCUSABLE =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

export interface DialogProps {
  readonly title: string;
  readonly description?: ReactNode;
  readonly onClose: () => void;
  readonly children?: ReactNode;
  /** Footer buttons. */
  readonly footer?: ReactNode;
  readonly wide?: boolean;
  /** Element to focus first (else the first focusable). */
  readonly initialFocus?: RefObject<HTMLElement | null>;
  /** Escape / scrim press close the dialog (default true). */
  readonly dismissible?: boolean;
  readonly onSubmit?: () => void;
}

/**
 * Modal dialog on black glass (elevation 3, 07 §7.2): `role="dialog"` with
 * `aria-modal`, labelled by its title; focus moves in, is trapped with
 * Tab/Shift+Tab, Escape closes, and focus returns to where it was. When
 * `onSubmit` is given the body is a form (Enter submits).
 */
export function Dialog({
  title,
  description,
  onClose,
  children,
  footer,
  wide = false,
  initialFocus,
  dismissible = true,
  onSubmit,
}: DialogProps) {
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const descId = useId();
  const latestClose = useRef(onClose);
  useEffect(() => {
    latestClose.current = onClose;
  });

  // A layout effect: focus moves in the same commit that inserts the dialog, so there is no
  // frame (or async caller) that sees the modal open with focus still behind it.
  useLayoutEffect(() => {
    const previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const el = ref.current;
    const target = initialFocus?.current ?? el?.querySelector<HTMLElement>(FOCUSABLE) ?? el;
    target?.focus({ preventScroll: true });
    return () => {
      if (previous?.isConnected === true) previous.focus({ preventScroll: true });
    };
  }, [initialFocus]);

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    if (e.key === 'Escape' && dismissible) {
      e.preventDefault();
      e.stopPropagation();
      latestClose.current();
      return;
    }
    if (e.key !== 'Tab') return;
    const el = ref.current;
    if (el === null) return;
    const items = [...el.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
      (n) => n.getAttribute('aria-hidden') !== 'true',
    );
    const first = items[0];
    const last = items[items.length - 1];
    if (first === undefined || last === undefined) {
      e.preventDefault();
      return;
    }
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  const content = (
    <>
      <div className={css.header}>
        <h2 id={titleId} className={css.title}>
          {title}
        </h2>
        {description !== undefined && (
          <p id={descId} className={css.description}>
            {description}
          </p>
        )}
      </div>
      <div className={css.body}>{children}</div>
      {footer !== undefined && <div className={css.footer}>{footer}</div>}
    </>
  );

  return createPortal(
    <div
      className={css.scrim}
      onPointerDown={(e) => {
        if (dismissible && e.target === e.currentTarget) latestClose.current();
      }}
    >
      <div
        ref={ref}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={description === undefined ? undefined : descId}
        tabIndex={-1}
        className={wide ? `${css.dialog} ${css.wide}` : css.dialog}
        onKeyDown={onKeyDown}
      >
        {onSubmit === undefined ? (
          content
        ) : (
          <form
            style={{ display: 'contents' }}
            noValidate
            onSubmit={(e) => {
              e.preventDefault();
              onSubmit();
            }}
          >
            {content}
          </form>
        )}
      </div>
    </div>,
    document.body,
  );
}
