import { createVar, style } from '@vanilla-extract/css';

import { vars } from '../tokens.css';

export const thumbX = createVar('wheel-thumb-x');
export const thumbY = createVar('wheel-thumb-y');

export const root = style({
  display: 'grid',
  gap: '10px',
  width: '260px',
  selectors: { '&[data-disabled]': { opacity: 0.5 } },
});

export const wheel = style({
  position: 'relative',
  justifySelf: 'center',
  width: '168px',
  height: '168px',
  borderRadius: '50%',
  touchAction: 'none',
  cursor: 'crosshair',
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
  outline: 'none',
  selectors: {
    '&:focus-visible': { outline: `${vars.focus.ring} solid ${vars.focus.color}`, outlineOffset: vars.focus.offset },
    '[data-disabled] > &': { cursor: 'not-allowed' },
  },
});

export const canvas = style({ display: 'block', width: '100%', height: '100%', borderRadius: '50%' });

export const thumb = style({
  position: 'absolute',
  left: thumbX,
  top: thumbY,
  width: '14px',
  height: '14px',
  marginLeft: '-7px',
  marginTop: '-7px',
  borderRadius: '50%',
  border: `2px solid ${vars.color.text.primary}`,
  boxShadow: vars.shadow.raised,
  pointerEvents: 'none',
});

export const channels = style({ display: 'grid', gridTemplateColumns: 'repeat(4, minmax(0, 1fr))', gap: '6px' });

export const legend = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(4, minmax(0, 1fr))',
  gap: '6px',
  marginTop: '-6px',
  textAlign: 'center',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.muted,
});

export const note = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted });
