import { style } from '@vanilla-extract/css';

import { focusRing, glowChipShadow, glowColor, glowCore, glowHost } from '../recipes.css';
import { vars } from '../tokens.css';

export const triggerChip = style([
  glowHost,
  {
    flex: 'none',
    width: '14px',
    height: '14px',
    borderRadius: vars.radius.xs,
    backgroundColor: glowCore,
    boxShadow: `${vars.shadow.chipBevel}, ${glowChipShadow}`,
    selectors: {
      '&[data-black]': { backgroundColor: 'transparent', border: `1px solid ${vars.color.border.hi}` },
    },
  },
]);

export const hex = style({
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
});

export const grid = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(8, 24px)',
  gap: '6px',
  padding: '2px',
});

/** A luminous swatch chip (07 §7.1 `color.content`): glowing core, bevel, bloom. */
export const swatch = style([
  glowHost,
  {
    position: 'relative',
    width: '24px',
    height: '24px',
    padding: 0,
    border: 'none',
    borderRadius: vars.radius.sm,
    backgroundColor: glowCore,
    boxShadow: `${vars.shadow.chipBevel}, ${glowChipShadow}`,
    cursor: 'pointer',
    outline: 'none',
    transitionProperty: 'transform',
    transitionDuration: vars.motion.duration.fast,
    transitionTimingFunction: vars.motion.easing.standard,
    selectors: {
      '&:hover': { transform: `translateY(calc(-1 * ${vars.press.lift}))` },
      '&:active': { transform: `translateY(${vars.press.sink.button})` },
      '&:focus-visible': focusRing,
      '&[data-black]': { backgroundColor: 'transparent', border: `1px solid ${vars.color.border.hi}` },
    },
  },
]);

/** Check mark on the chosen swatch (state never by colour alone). */
export const mark = style({
  position: 'absolute',
  inset: 0,
  display: 'grid',
  placeItems: 'center',
  color: vars.color.text.onAccent,
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.strong,
  pointerEvents: 'none',
  selectors: {
    '[data-black] > &': { color: vars.color.text.primary },
  },
});

export const ring = style({
  position: 'absolute',
  inset: '-3px',
  borderRadius: vars.radius.md,
  border: `2px solid ${glowColor}`,
  pointerEvents: 'none',
});
