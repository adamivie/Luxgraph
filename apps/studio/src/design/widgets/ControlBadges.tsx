import { type KeyboardEvent, type MouseEvent, useMemo } from 'react';

import { glowFromCss } from '../glow/glow';
import { glowInlineStyle } from '../glow/useGlow';
import { tokens } from '../tokens';
import * as css from './controlBadges.css';
import { type DemoState } from './types';

/** Context-menu handlers a badge forwards (the shell's `useContextMenu`). */
export interface BadgeMenuHandlers {
  readonly onContextMenu?: (e: MouseEvent<HTMLElement>) => void;
  readonly onKeyDown?: (e: KeyboardEvent<HTMLElement>) => void;
}

export interface LiveBadgeProps {
  /** The control's name ("Master intensity"). */
  readonly label: string;
  /** Releases the live override (`live.release {path}`). */
  readonly onRelease: () => void;
  /** Its menu ("Keep as default" = `live.capture`), opened with right-click / Shift+F10. */
  readonly menu?: BadgeMenuHandlers;
  readonly size?: 'default' | 'show';
  readonly demoState?: DemoState;
}

/**
 * Live override badge (07 §7.3 `L`, §4.7 show mode): the engine holds a live
 * value on this control that is not in the document. State is glyph + text +
 * colour (`L` + "Live" in `state.live`). Activating it releases the override.
 */
export function LiveBadge({ label, onRelease, menu, size = 'default', demoState }: LiveBadgeProps) {
  const glow = useMemo(() => glowFromCss(tokens.color.state.live, tokens.glow.level.active), []);
  return (
    <button
      type="button"
      className={css.live}
      style={glowInlineStyle(glow)}
      data-size={size}
      data-demo-state={demoState}
      data-badge="live"
      aria-label={`Live override on ${label}, press to release`}
      title="Live override: the engine holds this value outside the document. Press to release it."
      onClick={onRelease}
      {...menu}
    >
      <span className={css.glyph} aria-hidden="true">
        L
      </span>
      <span aria-hidden="true">Live</span>
    </button>
  );
}

/** The avatar colour of a client: one of the 24 content swatches, stable per client id. */
export function clientColor(clientId: number): string {
  const palette = tokens.color.content;
  // Knuth multiplicative hash spreads consecutive ids across the palette.
  const i = Math.abs(Math.imul(clientId, 2654435761) >>> 0) % palette.length;
  return palette[i] ?? tokens.color.accent.ui;
}

/** First letter of a display name ("FOH editor" → "F"); "?" for an empty name. */
export function nameInitial(name: string): string {
  const code = name.trim().codePointAt(0);
  return code === undefined ? '?' : String.fromCodePoint(code).toLocaleUpperCase();
}

export interface AvatarProps {
  readonly name: string;
  readonly clientId: number;
  readonly size?: 'default' | 'large';
  /** Accessible text; default the name. Pass `null` when the surrounding text names the client. */
  readonly label?: string | null;
}

/** A client's avatar (07 §6.3 presence): initial on its colour, with glow. */
export function Avatar({ name, clientId, size = 'default', label }: AvatarProps) {
  const glow = useMemo(() => glowFromCss(clientColor(clientId), tokens.glow.level.active), [clientId]);
  const text = label === undefined ? name : label;
  return (
    <span className={css.avatarHost} style={glowInlineStyle(glow)}>
      <span
        className={css.avatar}
        data-size={size}
        {...(text === null ? { 'aria-hidden': true } : { role: 'img', 'aria-label': text })}
      >
        {nameInitial(name)}
      </span>
    </span>
  );
}

export interface HolderChipProps {
  /** The client now holding the control. */
  readonly name: string;
  readonly clientId: number;
}

/**
 * "Held by …" chip (07 §4.7 preemption): shown for 2 s on a control another
 * client took over; announced politely.
 */
export function HolderChip({ name, clientId }: HolderChipProps) {
  const glow = useMemo(() => glowFromCss(tokens.color.accent.ui, tokens.glow.level.active), []);
  return (
    <span className={css.holder} style={glowInlineStyle(glow)} role="status" aria-live="polite" data-badge="holder">
      <Avatar name={name} clientId={clientId} label={null} />
      <span>Held by {name}</span>
    </span>
  );
}
