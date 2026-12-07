import { style } from '@vanilla-extract/css';

import { glassFloating, vars } from '@/design';

export const scrim = style({
  position: 'fixed',
  inset: 0,
  zIndex: vars.z.floating,
  display: 'grid',
  placeItems: 'start center',
  paddingTop: '12vh',
  backgroundColor: vars.color.well.edgeShade,
  backgroundImage: vars.texture.vignette,
});

export const dialog = style([
  glassFloating,
  {
    boxSizing: 'border-box',
    display: 'grid',
    gridTemplateRows: 'auto minmax(0, 1fr) auto',
    gap: '16px',
    width: 'min(560px, calc(100vw - 32px))',
    maxHeight: 'calc(100vh - 24vh)',
    padding: '20px 22px',
    color: vars.color.text.primary,
    outline: 'none',
  },
]);

export const wide = style({ width: 'min(760px, calc(100vw - 32px))' });

export const header = style({ display: 'grid', gap: '4px' });

export const title = style({
  margin: 0,
  fontSize: vars.type.ui.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '-0.01em',
});

export const description = style({
  margin: 0,
  fontSize: vars.type.ui.size.sm,
  lineHeight: 1.5,
  color: vars.color.text.secondary,
});

export const body = style({ display: 'grid', gap: '14px', alignContent: 'start', minHeight: 0, overflow: 'auto' });

export const footer = style({ display: 'flex', justifyContent: 'flex-end', gap: '8px' });
