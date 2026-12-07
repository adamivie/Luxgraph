import { style } from '@vanilla-extract/css';

import { glowChipShadow, glowColor, glowHost } from '../recipes.css';
import { vars } from '../tokens.css';

/** Inset well track holding the tabs (prototype workspace nav). */
export const list = style([
  glowHost,
  {
    display: 'inline-flex',
    gap: '3px',
    padding: '3px',
    borderRadius: vars.radius.md,
    backgroundColor: vars.color.well.fill,
    boxShadow: vars.shadow.wellInset,
  },
]);

export const tab = style({
  position: 'relative',
  minHeight: vars.touch.buildTarget,
  padding: '4px 12px',
  border: '1px solid transparent',
  borderRadius: vars.radius.sm,
  backgroundColor: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  whiteSpace: 'nowrap',
  cursor: 'pointer',
  transitionProperty: 'color, background-color, box-shadow',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    '&:hover:not([aria-disabled="true"]), &[data-demo-state="hover"]': { color: vars.color.text.primary },
    '&[aria-selected="true"]': {
      color: vars.color.text.primary,
      backgroundColor: vars.color.glass.fillRaised,
      backgroundImage: vars.bevel.convex,
      borderColor: vars.color.border.normal,
      boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.capDrop}`,
    },
    '&:active:not([aria-disabled="true"]), &[data-demo-state="pressed"]': {
      backgroundImage: vars.bevel.concave,
      boxShadow: vars.shadow.pressedInset,
    },
    '&[data-demo-state="focus"]': {
      outline: `${vars.focus.ring} solid ${vars.focus.color}`,
      outlineOffset: vars.focus.offset,
    },
    '&[aria-disabled="true"]': { opacity: 0.4, cursor: 'not-allowed' },
  },
});

/** Luminous 2 px underline on the selected tab (07 §7.3 segmented control "On"). */
export const indicator = style({
  position: 'absolute',
  left: '10px',
  right: '10px',
  bottom: '2px',
  height: '2px',
  borderRadius: '1px',
  backgroundColor: glowColor,
  boxShadow: glowChipShadow,
});

export const glyph = style({
  marginRight: '6px',
  fontSize: vars.type.ui.size.xs,
});
