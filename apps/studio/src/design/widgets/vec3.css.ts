import { style, styleVariants } from '@vanilla-extract/css';

import { vars } from '../tokens.css';

export const group = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(3, minmax(0, 1fr))',
  gap: '4px',
  minWidth: 0,
});

export const axis = style({
  display: 'flex',
  alignItems: 'center',
  gap: '3px',
  minWidth: 0,
});

/** Axis letter in its axis colour (X red, Y green, Z blue; 07 §9.2 gizmo colours). */
export const axisLabel = style({
  flex: 'none',
  width: '10px',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  fontWeight: vars.type.ui.weight.strong,
  textAlign: 'center',
});

export const field = style({
  flex: '1 1 auto',
  minWidth: 0,
});

export const axisColor = styleVariants({
  x: { color: vars.color.axis.x },
  y: { color: vars.color.axis.y },
  z: { color: vars.color.axis.z },
});
