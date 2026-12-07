import { style } from '@vanilla-extract/css';

import { focusRing, vars } from '@/design';

export const menu = style({
  boxSizing: 'border-box',
  display: 'grid',
  minWidth: '200px',
  maxWidth: '320px',
  padding: '6px',
  gap: '1px',
});

export const item = style({
  display: 'grid',
  gridTemplateColumns: '16px minmax(0, 1fr) auto',
  alignItems: 'center',
  gap: '8px',
  minHeight: '30px',
  padding: '4px 10px 4px 6px',
  border: '1px solid transparent',
  borderRadius: vars.radius.sm,
  background: 'none',
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  textAlign: 'left',
  cursor: 'pointer',
  selectors: {
    '&:hover, &:focus-visible': {
      backgroundColor: vars.color.glass.fillRaised,
      borderColor: vars.color.border.normal,
      boxShadow: vars.shadow.edgeRaised,
      outline: 'none',
    },
    '&:focus-visible': focusRing,
    '&[aria-disabled="true"]': { color: vars.color.text.muted, cursor: 'default' },
    '&[data-danger="true"]': { color: vars.color.state.error },
  },
});

export const check = style({ color: vars.color.accent.ui, fontSize: vars.type.ui.size.xs, textAlign: 'center' });

export const shortcut = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.muted,
});

export const separator = style({
  height: '1px',
  margin: '4px 6px',
  backgroundColor: vars.color.border.faint,
});

export const anchor = style({
  position: 'fixed',
  width: 0,
  height: 0,
  pointerEvents: 'none',
});
