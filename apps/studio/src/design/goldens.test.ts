import { describe, expect, it } from 'vitest';

import { STATE_GLYPHS } from './glyphs';
import { tokens } from './tokens';

/**
 * The visual specs (tests/visual/design.spec.ts) cannot import app sources and
 * restate these values; this pins them, so a token change fails here first and
 * the goldens are updated with it.
 */
describe('values restated by the visual goldens', () => {
  it('blur, motion and glyphs', () => {
    expect(tokens.blur.panel).toBe(18);
    expect(tokens.blur.popover).toBe(28);
    expect(tokens.motion.duration.slow).toBe(200);
    expect(tokens.motion.easing).toEqual({
      standard: 'cubic-bezier(0.2, 0.8, 0.2, 1)',
      enter: 'cubic-bezier(0.0, 0.0, 0.2, 1)',
      exit: 'cubic-bezier(0.4, 0.0, 1, 1)',
      press: 'cubic-bezier(0.3, 0.0, 0.2, 1)',
      release: 'cubic-bezier(0.34, 1.30, 0.64, 1)',
      linear: 'linear',
    });
    expect(STATE_GLYPHS).toEqual({
      ok: '✓',
      warn: '▲',
      error: '✕',
      info: 'ℹ',
      live: '●',
      armed: '◉',
      queued: '◷',
      recording: '⏺',
      ghost: '◌',
    });
    expect(tokens.color.content[0]).toBe('#FF3B5C');
    expect(tokens.color.glass.lowFx).toBe('#14161E');
  });
});
