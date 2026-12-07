import { style } from '@vanilla-extract/css';

import { floatingSolid, glassNested } from '../recipes.css';
import { vars } from '../tokens.css';

export const region = style({
  position: 'fixed',
  right: '16px',
  bottom: '16px',
  zIndex: vars.z.toast,
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'flex-end',
  gap: '8px',
  pointerEvents: 'none',
});

export const regionInline = style({
  position: 'static',
  alignItems: 'stretch',
});

/** One toast: solid floating glass, severity bar + glyph (never colour alone). */
export const toast = style([
  floatingSolid,
  {
    display: 'grid',
    gridTemplateColumns: 'auto 1fr auto',
    alignItems: 'center',
    gap: '10px',
    width: '360px',
    minHeight: '44px',
    padding: '8px 8px 8px 14px',
    pointerEvents: 'auto',
    overflow: 'hidden',
  },
]);

export const severityBar = style({
  position: 'absolute',
  left: 0,
  top: 0,
  bottom: 0,
  width: '3px',
  backgroundColor: 'currentColor',
});

export const severity = style({
  selectors: {
    '&[data-severity="info"]': { color: vars.color.state.info },
    '&[data-severity="ok"]': { color: vars.color.state.ok },
    '&[data-severity="warn"]': { color: vars.color.state.warn },
    '&[data-severity="error"]': { color: vars.color.state.error },
  },
});

export const glyph = style({
  fontSize: vars.type.ui.size.md,
  lineHeight: 1,
});

export const message = style({
  fontSize: vars.type.ui.size.md,
  color: vars.color.text.primary,
  lineHeight: 1.35,
});

export const count = style({
  marginLeft: '6px',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
});

export const actions = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
});

/** Banner (07 §21.1): full-width strip at the top of the main view. */
export const banner = style([
  glassNested,
  {
    display: 'grid',
    gridTemplateColumns: 'auto 1fr auto',
    alignItems: 'center',
    gap: '12px',
    minHeight: '40px',
    padding: '6px 8px 6px 16px',
    overflow: 'hidden',
    borderRadius: vars.radius.md,
  },
]);
