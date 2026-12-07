import { style } from '@vanilla-extract/css';

import { vars } from '@/design';

export const root = style({
  display: 'grid',
  gridTemplateRows: 'auto auto minmax(0, 1fr) auto',
  gap: '8px',
  height: '100%',
  padding: '8px',
  boxSizing: 'border-box',
  backgroundColor: vars.color.base[0],
});

export const workspace = style({ minHeight: 0, minWidth: 0 });

export const modeView = style({ height: '100%', minHeight: 0, outline: 'none' });

export const toasts = style({ position: 'relative', zIndex: vars.z.toast });
