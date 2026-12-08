import { style, styleVariants } from '@vanilla-extract/css';

import { focusRing, glowChipShadow, glowColor, glowHost, lowFx } from '../recipes.css';
import { vars } from '../tokens.css';

/** One inset well holding the segments (07 §7.3 segmented control). */
export const group = style([
  glowHost,
  {
    display: 'inline-flex',
    alignItems: 'stretch',
    gap: '2px',
    padding: '2px',
    borderRadius: vars.radius.sm,
    backgroundColor: vars.color.well.fill,
    backgroundImage: vars.texture.wellFill,
    boxShadow: vars.shadow.wellInset,
    maxWidth: '100%',
  },
]);

/** Size classes (selectors on the segments key off them). */
export const size = styleVariants({ sm: {}, md: {} });

export const segment = style({
  position: 'relative',
  display: 'inline-flex',
  alignItems: 'center',
  justifyContent: 'center',
  gap: '5px',
  minWidth: vars.touch.buildTarget,
  minHeight: vars.touch.buildTarget,
  padding: '0 10px',
  border: '1px solid transparent',
  borderRadius: vars.radius.xs,
  backgroundColor: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  whiteSpace: 'nowrap',
  cursor: 'pointer',
  outline: 'none',
  transitionProperty: 'color, background-color, box-shadow, transform',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    [`${size.sm} &`]: { minHeight: vars.touch.buildTarget, padding: '0 8px', fontSize: vars.type.ui.size.xs },
    [`${size.md} &`]: { minHeight: '28px' },
    '&[data-icon-only]': { padding: 0, minWidth: '28px' },
    [`${size.sm} &[data-icon-only]`]: { minWidth: vars.touch.buildTarget },
    '&:hover:not([aria-disabled="true"]), &[data-demo-state="hover"]': { color: vars.color.text.primary },
    '&[aria-checked="true"]': {
      color: vars.color.text.primary,
      backgroundColor: vars.color.glass.fillRaised,
      backgroundImage: vars.bevel.convex,
      borderColor: vars.color.border.normal,
      boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.capDrop}`,
    },
    [`${lowFx}[aria-checked="true"]`]: { backgroundColor: vars.color.glass.lowFxRaised },
    '&:active:not([aria-disabled="true"]), &[data-demo-state="pressed"]': {
      transform: `translateY(${vars.press.sink.button})`,
      backgroundImage: vars.bevel.concave,
      boxShadow: vars.shadow.pressedInset,
      transitionDuration: vars.motion.duration.press,
      transitionTimingFunction: vars.motion.easing.press,
    },
    '&:focus-visible, &[data-demo-state="focus"]': focusRing,
    '&[aria-disabled="true"]': { opacity: 0.4, cursor: 'not-allowed' },
  },
});

/** Luminous 2 px underline on the selected segment (07 §7.3 Button "On" for segmented controls). */
export const indicator = style({
  position: 'absolute',
  left: '8px',
  right: '8px',
  bottom: '2px',
  height: '2px',
  borderRadius: '1px',
  backgroundColor: glowColor,
  boxShadow: glowChipShadow,
  pointerEvents: 'none',
  selectors: {
    '[data-icon-only] > &': { left: '6px', right: '6px' },
  },
});

export const glyph = style({
  fontSize: vars.type.ui.size.sm,
  lineHeight: 1,
});
