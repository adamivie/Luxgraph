import { style, styleVariants } from '@vanilla-extract/css';

import { lowFx } from '../recipes.css';
import { vars } from '../tokens.css';

export const padding = styleVariants({
  none: { padding: 0 },
  sm: { padding: '10px' },
  md: { padding: '16px' },
  lg: { padding: '22px' },
});

/** Docked edges are square (07 §7.2). */
export const docked = styleVariants({
  left: { borderTopLeftRadius: 0, borderBottomLeftRadius: 0 },
  right: { borderTopRightRadius: 0, borderBottomRightRadius: 0 },
  top: { borderTopLeftRadius: 0, borderTopRightRadius: 0 },
  bottom: { borderBottomLeftRadius: 0, borderBottomRightRadius: 0 },
});

export const header = style({
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: '8px',
  minHeight: '32px',
  marginBottom: '10px',
});

export const title = style({
  margin: 0,
  fontSize: vars.type.ui.size.md,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const actions = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
});

/** Layer 1 over the viewport: the pre-blurred copy, under fill/grain/edge. */
export const viewportCanvas = style({
  position: 'absolute',
  inset: 0,
  zIndex: -3,
  width: '100%',
  height: '100%',
  borderRadius: 'inherit',
  pointerEvents: 'none',
  selectors: {
    [lowFx]: { display: 'none' },
  },
});

export const popoverLayer = style({
  position: 'fixed',
  zIndex: vars.z.floating,
});

export const popoverBody = style({
  minWidth: '200px',
  maxWidth: '420px',
  maxHeight: '70vh',
  overflow: 'auto',
  padding: '12px',
});

/** The glass fill + sheen, above the viewport copy (07 §7.2 layer 2 over layer 1). */
export const viewportFill = style({
  position: 'absolute',
  inset: 0,
  zIndex: -2,
  borderRadius: 'inherit',
  backgroundColor: vars.color.glass.fill,
  backgroundImage: vars.texture.glassSheen,
  pointerEvents: 'none',
  selectors: {
    [lowFx]: { backgroundColor: vars.color.glass.lowFx },
  },
});
