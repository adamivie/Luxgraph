import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  useMemo,
  useRef,
  useState,
} from 'react';

import { oklchToRgb, parseColor, rgbToOklch, toHex } from '../color';
import { useReducedMotion } from '../fx';
import { glowFromCss, playingIntensity } from '../glow/glow';
import { GlowChip } from '../glow/GlowChip';
import { type GlowSource } from '../glow/GlowDriver';
import { glowInlineStyle, useGlow } from '../glow/useGlow';
import { usePulseGlow } from '../glow/usePulse';
import { visuallyHidden } from '../recipes.css';
import { tokens } from '../tokens';
import * as css from './clipSlot.css';
import { cx, type DemoState, flag, inlineVars, varName } from './types';

const TILT_X = varName(css.tiltX);
const TILT_Y = varName(css.tiltY);

/** Clip slot states (07 §12.2) that the pad renders. */
export type ClipSlotState = 'empty' | 'stopped' | 'queued' | 'playing' | 'stopping' | 'recording';

/** State glyphs (07 §7.8): every state has a shape, never colour alone. */
export const CLIP_GLYPHS: Record<ClipSlotState, string> = {
  empty: '■',
  stopped: '■',
  queued: '◷',
  playing: '▶',
  stopping: '■',
  recording: '⏺',
};

const STATE_LABELS: Record<ClipSlotState, string> = {
  empty: 'Empty',
  stopped: 'Stopped',
  queued: 'Queued',
  playing: 'Playing',
  stopping: 'Stopping',
  recording: 'Recording',
};

export interface ClipSlotProps {
  readonly state: ClipSlotState;
  /** Clip name (ignored when empty). */
  readonly name?: string;
  /** Clip colour from the Document. */
  readonly color?: string;
  /** Empty slot with a stop button (07 §12.2). */
  readonly hasStop?: boolean;
  /** Small right-aligned meta text (launch quantize, length). */
  readonly meta?: string;
  /** Queued countdown in beats ("2.3"). */
  readonly countdown?: string | undefined;
  /** Loop position 0–1 while playing. */
  readonly progress?: number;
  /** Live glow while playing: track `color_avg` and strip mean (07 §7.4). Static clip colour otherwise. */
  readonly liveGlow?: GlowSource | null;
  /** Engine beat clock for the queued blink (07 §4.8). */
  readonly beatNow?: () => number;
  /** Launch quantize in beats (queued blink period). Default 1. */
  readonly gridBeats?: number;
  /** Graph failed (07 §12.2 error corner); the tile stays launchable. */
  readonly error?: boolean;
  /**
   * Fired on `pointerdown` (and Enter/Space) — before any animation, so the
   * launch leaves in the same frame (07 §7.3, §7.5).
   */
  readonly onLaunch?: () => void;
  readonly disabled?: boolean;
  /** Part of a multi-selection (07 §12.4 `Ctrl+click`); drawn as an accent ring and announced. */
  readonly selected?: boolean;
  /** Live preview (07 §12.2 thumbnail): a canvas or poster drawn behind the label. */
  readonly thumb?: ReactNode;
  /** Roving focus (07 §22.2): the grid owns which tile is tabbable. Default: 0 when launchable. */
  readonly tabIndex?: number;
  /** Runs before the pad's own Enter/Space handling; call `preventDefault()` to take the key. */
  readonly onKeyDown?: (e: ReactKeyboardEvent<HTMLButtonElement>) => void;
  /** `Ctrl`/`Cmd` + pointerdown toggles the selection instead of launching. */
  readonly onSelect?: (() => void) | undefined;
  readonly size?: 'grid' | 'show';
  readonly demoState?: DemoState;
  readonly className?: string;
}

/** Tile fill: Document colour at the state's OKLCh lightness, chroma kept (gamut-mapped). */
export function padFill(color: string, playing: boolean): string {
  const lch = rgbToOklch(parseColor(color).rgb);
  return toHex(oklchToRgb({ ...lch, l: playing ? tokens.pad.playingL : tokens.pad.stoppedL }));
}

/**
 * Clip pad / clip slot (07 §7.3, §12.2): physical bevelled tile in the clip
 * colour that sinks 2 px when pressed, lifts and tilts toward the pointer on
 * hover, blinks phase-locked to the beat when queued and glows with the live
 * colour when playing.
 */
export function ClipSlot({
  state,
  name = '',
  color = tokens.color.content[11],
  hasStop = false,
  meta,
  countdown,
  progress = 0,
  liveGlow,
  beatNow,
  gridBeats = 1,
  error = false,
  onLaunch,
  disabled = false,
  selected = false,
  thumb,
  tabIndex,
  onKeyDown: onKeyDownProp,
  onSelect,
  size = 'grid',
  demoState,
  className,
}: ClipSlotProps) {
  const ref = useRef<HTMLButtonElement>(null);
  const [pressing, setPressing] = useState(false);
  const reduced = useReducedMotion();
  const playing = state === 'playing';
  const pulse = state === 'queued' || state === 'stopping' ? 'queued' : state === 'recording' ? 'recording' : null;
  const pulseColor = state === 'recording' ? tokens.color.state.recording : tokens.color.state.queued;
  usePulseGlow(ref, disabled ? null : pulse, pulseColor, {
    beatNow,
    gridBeats: state === 'stopping' ? gridBeats / 2 : gridBeats,
  });
  const liveSource = playing && !disabled ? liveGlow : null;
  useGlow(ref, liveSource);

  const staticGlow = useMemo(
    () => glowFromCss(color, playing && !disabled ? playingIntensity(0.5) : tokens.glow.level.off),
    [color, playing, disabled],
  );
  const dynamic = pulse !== null || (liveSource !== null && liveSource !== undefined);
  const fill = useMemo(() => padFill(color, playing), [color, playing]);
  const varsStyle = inlineVars([
    [css.fillColor, fill],
    [css.progress, String(Math.min(1, Math.max(0, progress)))],
  ]);

  const launch = (): void => {
    if (!disabled) onLaunch?.();
  };
  const interactive = state !== 'empty' || hasStop;
  const glyph = state === 'queued' && reduced ? 'Q' : CLIP_GLYPHS[state];
  const stateText =
    state === 'queued' && countdown !== undefined ? `${STATE_LABELS[state]} · ${countdown}` : STATE_LABELS[state];
  // Empty slots have no visible text and are labelled; other pads are named by their
  // visible text (name, meta, state), so the accessible name contains what is on screen.
  const emptyLabel = hasStop ? 'Empty slot, stop track' : 'Empty slot';

  const onPointerDown = (e: ReactPointerEvent<HTMLButtonElement>): void => {
    if (e.button !== 0 || disabled || !interactive) return;
    if ((e.ctrlKey || e.metaKey) && onSelect !== undefined) {
      e.preventDefault();
      onSelect();
      return;
    }
    launch();
    setPressing(true);
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const endPress = (): void => {
    setPressing(false);
  };
  const onPointerMove = (e: ReactPointerEvent<HTMLButtonElement>): void => {
    if (e.pointerType !== 'mouse' || pressing) return;
    const r = e.currentTarget.getBoundingClientRect();
    const max = tokens.press.tiltMaxDeg;
    const nx = (e.clientX - r.left) / r.width - 0.5;
    const ny = (e.clientY - r.top) / r.height - 0.5;
    const style = e.currentTarget.style;
    style.setProperty(TILT_X, `${(-ny * 2 * max).toFixed(2)}deg`);
    style.setProperty(TILT_Y, `${(nx * 2 * max).toFixed(2)}deg`);
  };
  const onKeyDown = (e: ReactKeyboardEvent<HTMLButtonElement>): void => {
    onKeyDownProp?.(e);
    if (e.defaultPrevented) return;
    if ((e.key === 'Enter' || e.key === ' ') && !e.repeat && interactive) {
      e.preventDefault();
      launch();
      setPressing(true);
    }
  };

  return (
    <button
      ref={ref}
      type="button"
      className={cx(css.pad, className)}
      style={dynamic ? varsStyle : glowInlineStyle(staticGlow, varsStyle)}
      data-state={state}
      data-size={size}
      data-has-stop={flag(hasStop)}
      data-pressing={flag(pressing)}
      data-disabled={flag(disabled)}
      data-selected={flag(selected)}
      data-demo-state={demoState}
      {...(state === 'empty' ? { 'aria-label': emptyLabel } : {})}
      aria-disabled={disabled || !interactive || undefined}
      tabIndex={tabIndex ?? (interactive ? 0 : -1)}
      onPointerDown={onPointerDown}
      onPointerUp={endPress}
      onPointerCancel={endPress}
      onPointerMove={onPointerMove}
      onPointerLeave={(e) => {
        e.currentTarget.style.removeProperty(TILT_X);
        e.currentTarget.style.removeProperty(TILT_Y);
      }}
      onKeyDown={onKeyDown}
      onKeyUp={endPress}
      onBlur={endPress}
    >
      {state === 'empty' ? (
        hasStop && (
          <span className={css.emptyGlyph} aria-hidden="true">
            ■
          </span>
        )
      ) : (
        <>
          {thumb !== undefined && (
            <span className={css.thumb} aria-hidden="true">
              {thumb}
            </span>
          )}
          <GlowChip
            className={css.chip}
            color={color}
            shape="bar"
            intensity={playing ? tokens.glow.level.playing : tokens.glow.level.idle}
          />
          <span className={css.head}>
            <span className={css.name}>{name}</span>
            {meta !== undefined && (
              <>
                <span className={visuallyHidden}>, </span>
                <span className={css.meta}>{meta}</span>
              </>
            )}
          </span>
          <span className={visuallyHidden}>, </span>
          <span className={css.status}>
            <span aria-hidden="true">{glyph}</span> {stateText}
          </span>
          {selected && <span className={visuallyHidden}>, selected</span>}
          {playing && <span className={css.progressLine} aria-hidden="true" />}
          {error && (
            <>
              <span className={visuallyHidden}>, graph failed</span>
              <span className={css.errorCorner} aria-hidden="true">
                ✕
              </span>
            </>
          )}
        </>
      )}
    </button>
  );
}
