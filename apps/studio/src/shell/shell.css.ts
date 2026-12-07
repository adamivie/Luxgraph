import { style } from '@vanilla-extract/css';

import { vars } from '@/design';

export const root = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '8px',
  height: '100%',
  padding: '8px',
  boxSizing: 'border-box',
  position: 'relative',
  isolation: 'isolate',
  backgroundColor: vars.color.base[0],
});

/** Content colour `i` as soft ambient light (the theme types the palette as a numeric-key record). */
const ambient = (i: number, alpha: number): string =>
  `rgb(from ${vars.color.content[String(i) as `${number}`] ?? vars.color.accent.ui} r g b / ${String(alpha)})`;

/**
 * Stage ambience behind the docked glass (approved prototypes: soft cyan and
 * violet stage light, vignette, grain). Without it the glass has nothing to
 * refract and reads as flat grey; with the 3D viewport (wave C) the viewport
 * becomes the backdrop and this stays as the base under it.
 */
export const backdrop = style({
  position: 'absolute',
  inset: 0,
  zIndex: -1,
  pointerEvents: 'none',
  backgroundImage: [
    `radial-gradient(640px 420px at 82% 28%, ${ambient(10, 0.1)}, transparent 70%)`,
    `radial-gradient(560px 380px at 18% 88%, ${ambient(14, 0.1)}, transparent 70%)`,
    `radial-gradient(520px 360px at 45% 6%, ${ambient(11, 0.06)}, transparent 70%)`,
  ].join(', '),
});

export const backdropLayer = style({ zIndex: -1 });

export const workspace = style({ flex: '1 1 auto', minHeight: 0, minWidth: 0 });

export const modeView = style({ height: '100%', minHeight: 0, outline: 'none' });

export const toasts = style({ position: 'relative', zIndex: vars.z.toast });
