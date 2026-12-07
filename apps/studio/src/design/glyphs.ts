import { type StateColor, tokens } from './tokens';
import { type Palette } from './fx';

/**
 * State glyphs (07 §7.8): every state is shown with a glyph/shape as well as a
 * colour, never by colour or glow alone (§22.1, VD-10).
 */
export const STATE_GLYPHS: Record<StateColor, string> = {
  ok: '✓',
  warn: '▲',
  error: '✕',
  info: 'ℹ',
  live: '●',
  armed: '◉',
  queued: '◷',
  recording: '⏺',
  ghost: '◌',
};

/** Other mandatory glyphs (07 §7.8). */
export const GLYPHS = {
  playing: '▶',
  stopped: '■',
  locked: '⚿',
  outgoing: '⇢',
} as const;

/** A semantic state colour under the active palette (the CVD swap of §22.1 applies to JS-computed glows too). */
export function stateColor(state: StateColor, palette: Palette): string {
  return palette === 'cvd' ? tokens.color.stateCvd[state] : tokens.color.state[state];
}
