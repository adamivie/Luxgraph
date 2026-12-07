import {
  type ButtonHTMLAttributes,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type Ref,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { usePulseGlow } from '../glow/usePulse';
import { tokens } from '../tokens';
import * as css from './button.css';
import { cx, type DemoState, flag, varName } from './types';

const HOLD_PROGRESS = varName(css.holdProgress);

export type ButtonSize = 'compact' | 'default' | 'touch' | 'show';

type NativeButtonProps = Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'color' | 'disabled' | 'type'>;

export interface ButtonProps extends NativeButtonProps {
  readonly children?: ReactNode;
  readonly size?: ButtonSize;
  /** `safety`: Blackout / Panic styling (07 §7.3). */
  readonly variant?: 'default' | 'safety';
  /** Outputs armed / record arm: pulsing armed glow (07 §7.4); the label must also say so (e.g. "◉ ARMED"). */
  readonly armed?: boolean;
  /** Square icon button; give it an `aria-label`. */
  readonly iconOnly?: boolean;
  /**
   * Disabled via `aria-disabled` (the button stays focusable so its tooltip
   * and reason remain reachable, 07 §22.1); clicks are suppressed.
   */
  readonly disabled?: boolean;
  readonly demoState?: DemoState;
  readonly ref?: Ref<HTMLButtonElement> | undefined;
}

/**
 * Raised physical button (07 §7.3): bevelled glass, hover lift, press sink.
 * Variants: default, safety (permanent idle glow ring, steady alert when
 * `aria-pressed`), armed (pulsing ring).
 */
export function Button({
  children,
  size = 'default',
  variant = 'default',
  armed = false,
  iconOnly = false,
  disabled = false,
  demoState,
  className,
  onClick,
  ref: forwarded,
  ...rest
}: ButtonProps) {
  const ref = useRef<HTMLButtonElement>(null);
  const setRef = useCallback(
    (el: HTMLButtonElement | null) => {
      ref.current = el;
      if (typeof forwarded === 'function') forwarded(el);
      else if (forwarded) forwarded.current = el;
    },
    [forwarded],
  );
  const engaged = rest['aria-pressed'] === true || rest['aria-pressed'] === 'true';
  usePulseGlow(ref, armed ? 'armed' : null, tokens.color.state.armed);
  const glow = useMemo(
    () =>
      variant === 'safety'
        ? glowFromCss(tokens.color.safety.blackoutRing, engaged ? tokens.glow.level.alert : tokens.glow.level.idle)
        : null,
    [variant, engaged],
  );
  return (
    <button
      ref={setRef}
      type="button"
      {...rest}
      className={cx(
        css.button,
        css.size[size],
        iconOnly && css.iconOnly,
        variant === 'safety' && css.safety,
        armed && css.armed,
        className,
      )}
      style={glow === null || armed ? rest.style : glowInlineStyle(glow, rest.style)}
      aria-disabled={disabled || undefined}
      data-disabled={flag(disabled)}
      data-demo-state={demoState}
      onClick={(e) => {
        if (disabled) {
          e.preventDefault();
          return;
        }
        onClick?.(e);
      }}
    >
      {children}
    </button>
  );
}

export interface ToggleProps extends Omit<ButtonProps, 'onClick' | 'variant' | 'aria-pressed' | 'onChange'> {
  readonly pressed: boolean;
  readonly onPressedChange: (pressed: boolean) => void;
  /** LED / underline colour when on (semantic state or accent). Default `accent.ui`. */
  readonly color?: string;
  /** `led` (default) or a full-width `underline` for segmented controls (07 §7.3). */
  readonly indicator?: 'led' | 'underline';
}

/** Two-state button with a luminous LED chip (07 §7.3 Toggle "On"); `aria-pressed`. */
export function Toggle({
  pressed,
  onPressedChange,
  color = tokens.color.accent.ui,
  indicator = 'led',
  children,
  style,
  ...rest
}: ToggleProps) {
  const glow = useMemo(() => glowFromCss(color, tokens.glow.level.active), [color]);
  return (
    <Button
      {...rest}
      aria-pressed={pressed}
      style={glowInlineStyle(glow, style)}
      onClick={() => {
        onPressedChange(!pressed);
      }}
    >
      {indicator === 'led' && <span className={css.led} aria-hidden="true" />}
      {children}
      {indicator === 'underline' && <span className={css.underline} aria-hidden="true" />}
    </Button>
  );
}

export interface HoldButtonProps extends Omit<ButtonProps, 'onClick'> {
  /** Called once the hold completes (07 §19.4 danger model "hold"). */
  readonly onConfirm: () => void;
  /** Hold duration; default `timing.holdConfirmMs` (800 ms). */
  readonly holdMs?: number;
  /** Clock for tests; default `performance.now`. */
  readonly now?: () => number;
}

/**
 * Hold-to-confirm button (07 §7.3): a 2 px ring fills clockwise, linearly, over
 * the hold time; releasing early cancels. Pointer or Space/Enter. Progress is
 * written per frame to a CSS variable (state feedback, not decoration: it
 * still shows with reduced motion).
 */
export function HoldButton({
  onConfirm,
  holdMs = tokens.timing.holdConfirmMs,
  now = () => performance.now(),
  disabled = false,
  children,
  ...rest
}: HoldButtonProps) {
  const fillRef = useRef<SVGRectElement>(null);
  const hold = useRef<{ start: number; frame: number } | null>(null);
  const [holding, setHolding] = useState(false);
  const latest = useRef({ onConfirm, holdMs, now });
  useEffect(() => {
    latest.current = { onConfirm, holdMs, now };
  });

  const write = (p: number): void => {
    fillRef.current?.style.setProperty(HOLD_PROGRESS, p.toFixed(3));
  };
  const cancel = (): void => {
    const h = hold.current;
    if (h === null) return;
    cancelAnimationFrame(h.frame);
    hold.current = null;
    setHolding(false);
    write(0);
  };
  const begin = (): void => {
    if (disabled || hold.current !== null) return;
    const start = latest.current.now();
    const step = (): void => {
      const h = hold.current;
      if (h === null) return;
      const p = Math.min(1, (latest.current.now() - h.start) / latest.current.holdMs);
      write(p);
      if (p >= 1) {
        hold.current = null;
        setHolding(false);
        write(0);
        latest.current.onConfirm();
        return;
      }
      h.frame = requestAnimationFrame(step);
    };
    hold.current = { start, frame: requestAnimationFrame(step) };
    setHolding(true);
  };
  useEffect(
    () => () => {
      const h = hold.current;
      if (h !== null) cancelAnimationFrame(h.frame);
    },
    [],
  );

  const isHoldKey = (e: ReactKeyboardEvent): boolean => e.key === ' ' || e.key === 'Enter';
  return (
    <Button
      {...rest}
      disabled={disabled}
      data-pressing={flag(holding)}
      onPointerDown={(e) => {
        if (e.button === 0) {
          e.currentTarget.setPointerCapture(e.pointerId);
          begin();
        }
      }}
      onPointerUp={cancel}
      onPointerCancel={cancel}
      onKeyDown={(e) => {
        if (!isHoldKey(e)) return;
        e.preventDefault();
        if (!e.repeat) begin();
      }}
      onKeyUp={(e) => {
        if (isHoldKey(e)) cancel();
      }}
      onBlur={cancel}
    >
      {children}
      <svg className={css.holdRing} aria-hidden="true" preserveAspectRatio="none">
        <rect className={css.holdTrack} />
        <rect ref={fillRef} className={css.holdFill} pathLength={1} />
      </svg>
    </Button>
  );
}
