import { createVar, style } from '@vanilla-extract/css';

import { focusRing, glowChipShadow, glowColor, glowHost } from '../recipes.css';
import { vars } from '../tokens.css';

export const rowHeight = createVar('tree-row-h');
export const depth = createVar('tree-depth');

/** Scroll viewport and ARIA tree (focus stays here; rows are `aria-activedescendant`). */
export const tree = style([
  glowHost,
  {
    position: 'relative',
    height: '100%',
    minHeight: '120px',
    overflowY: 'auto',
    overflowX: 'hidden',
    outline: 'none',
    borderRadius: vars.radius.sm,
    selectors: {
      '&:focus-visible': focusRing,
    },
  },
]);

export const spacer = style({
  position: 'relative',
  width: '100%',
});

export const row = style({
  position: 'absolute',
  left: 0,
  right: 0,
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  height: rowHeight,
  paddingLeft: `calc(4px + ${depth} * 14px)`,
  paddingRight: '8px',
  borderRadius: vars.radius.sm,
  color: vars.color.text.primary,
  fontSize: vars.type.ui.size.sm,
  cursor: 'default',
  userSelect: 'none',
  selectors: {
    '&:hover': { backgroundColor: vars.color.border.faint },
    '&[aria-selected="true"]': {
      backgroundColor: vars.color.glass.fillRaised,
      boxShadow: vars.shadow.edgeRaised,
    },
    '&[aria-selected="true"]::before': {
      content: '""',
      position: 'absolute',
      left: 0,
      top: '4px',
      bottom: '4px',
      width: '2px',
      borderRadius: '1px',
      backgroundColor: glowColor,
      boxShadow: glowChipShadow,
    },
    '&[data-active]': { outline: `1px solid ${vars.color.border.hi}`, outlineOffset: '-1px' },
    [`${tree}:focus-visible &[data-active]`]: { outline: `${vars.focus.ring} solid ${vars.focus.color}` },
    '&[aria-disabled="true"]': { color: vars.color.text.muted },
    '&[data-dragging]': { opacity: 0.5 },
  },
});

export const chevron = style({
  display: 'inline-grid',
  placeItems: 'center',
  flex: 'none',
  width: '14px',
  height: '14px',
  padding: 0,
  border: 'none',
  background: 'transparent',
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
  cursor: 'pointer',
  transitionProperty: 'transform',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    '[aria-expanded="true"] > &': { transform: 'rotate(90deg)' },
  },
});

export const chevronSpacer = style({ flex: 'none', width: '14px' });

export const glyph = style({
  flex: 'none',
  width: '14px',
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.sm,
  textAlign: 'center',
});

export const label = style({
  flex: '1 1 auto',
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const detail = style({
  flex: 'none',
  color: vars.color.text.muted,
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
});

export const lock = style({
  flex: 'none',
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
});

export const rename = style({
  flex: '1 1 auto',
  minWidth: 0,
  height: '20px',
  padding: '0 4px',
  border: `1px solid ${vars.color.accent.focus}`,
  borderRadius: vars.radius.xs,
  backgroundColor: vars.color.well.fill,
  color: vars.color.text.primary,
  font: 'inherit',
  outline: 'none',
});

/** Drop position indicator: a glowing accent line between rows. */
export const dropLine = style({
  position: 'absolute',
  left: '4px',
  right: '4px',
  height: '2px',
  marginTop: '-1px',
  borderRadius: '1px',
  backgroundColor: glowColor,
  boxShadow: glowChipShadow,
  pointerEvents: 'none',
});
