import { style } from '@vanilla-extract/css';

import { lowFx } from '../recipes.css';
import { vars } from '../tokens.css';

/** Pill chip on glass (prototype status/device chips): LED + glyph + label + optional mono value. */
export const chip = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  height: '24px',
  padding: '0 10px 0 8px',
  border: `1px solid ${vars.color.border.faint}`,
  borderRadius: vars.radius.pill,
  backgroundColor: vars.color.glass.fillSunken,
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  whiteSpace: 'nowrap',
  selectors: {
    'button&': {
      cursor: 'pointer',
      transitionProperty: 'border-color, background-color',
      transitionDuration: vars.motion.duration.fast,
      transitionTimingFunction: vars.motion.easing.standard,
    },
    'button&:hover, &[data-demo-state="hover"]': { borderColor: vars.color.border.hi },
    'button&:active, &[data-demo-state="pressed"]': { backgroundColor: vars.color.well.fill },
    '&[data-demo-state="focus"]': {
      outline: `${vars.focus.ring} solid ${vars.focus.color}`,
      outlineOffset: vars.focus.offset,
    },
    '&[data-disabled]': { opacity: 0.4, cursor: 'not-allowed' },
    [lowFx]: { backgroundColor: vars.color.well.fill },
  },
});

export const glyph = style({
  fontSize: vars.type.ui.size.xs,
  lineHeight: 1,
});

export const value = style({
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
});
