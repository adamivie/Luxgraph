import { assignVars, globalStyle } from '@vanilla-extract/css';

import { focusRing, reducedMotionQuery } from './recipes.css';
import { tokens } from './tokens';
import { vars } from './tokens.css';

/**
 * Document-level defaults (07 §7.1, §7.5, §22): dark base canvas, bundled UI
 * type, focus ring, the CVD palette swap and reduced motion.
 */

globalStyle('*, *::before, *::after', {
  boxSizing: 'border-box',
});

globalStyle('html, body', {
  margin: 0,
  height: '100%',
  backgroundColor: vars.color.base[0],
  color: vars.color.text.primary,
  fontFamily: vars.type.ui.family,
  fontSize: vars.type.ui.size.md,
  fontWeight: vars.type.ui.weight.normal,
  WebkitFontSmoothing: 'antialiased',
  colorScheme: 'dark',
});

globalStyle('#root', {
  height: '100%',
});

globalStyle(':focus-visible', focusRing);

globalStyle('a', {
  color: vars.color.accent.focus,
});

globalStyle('a:hover', {
  color: vars.color.text.primary,
});

/** "CVD-safe palette" (07 §22.1): swaps the semantic state colours page-wide. Glyphs stay. */
globalStyle(':root[data-palette="cvd"]', {
  vars: assignVars(vars.color.state, tokens.color.stateCvd),
});

/**
 * Reduced motion (07 §7.5), from the OS or the in-app setting: no pulses, no
 * breathing, no parallax, no easing. Press states still change (they are
 * state, not motion) but jump without a transition. Engine-driven values are
 * never CSS-animated in the first place.
 */
const stillness = {
  animationName: 'none !important',
  transitionDuration: '0ms !important',
  transitionDelay: '0ms !important',
} as const;

globalStyle('*, *::before, *::after', {
  '@media': { [reducedMotionQuery]: stillness },
});

globalStyle(
  ':root[data-motion="reduced"] *, :root[data-motion="reduced"] *::before, :root[data-motion="reduced"] *::after',
  stillness,
);
