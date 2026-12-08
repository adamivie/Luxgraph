/**
 * Show mode styles (07 §14): big touch targets on black glass, safety row
 * always visible, lock banner pinned on top.
 *
 * Owner: design agent.
 */

import { style } from '@vanilla-extract/css';

import { raisedCard, vars } from '@/design';

export const root = style({
  display: 'grid',
  gridTemplateRows: 'auto auto minmax(0, 1fr) auto',
  gap: '14px',
  minHeight: 0,
  height: '100%',
  padding: '16px 20px',
  boxSizing: 'border-box',
});

export const header = style({ display: 'flex', alignItems: 'center', gap: '12px', flexWrap: 'wrap' });

export const title = style({
  margin: 0,
  fontSize: vars.type.show.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const headerEnd = style({ marginLeft: 'auto', display: 'flex', alignItems: 'center', gap: '10px' });

export const body = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr) auto',
  gap: '16px',
  minHeight: 0,
});

export const tracks = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fill, minmax(300px, 1fr))',
  gridAutoRows: 'min-content',
  gap: '12px',
  alignContent: 'start',
  overflow: 'auto',
  minHeight: 0,
});

export const card = style([
  raisedCard,
  {
    position: 'relative',
    display: 'grid',
    gap: '10px',
    padding: '14px 14px 14px 20px',
    selectors: { '&[data-muted="true"]': { opacity: 0.72 } },
  },
]);

export const chip = style({ position: 'absolute', left: '6px', top: '14px', bottom: '14px' });

export const cardName = style({
  fontSize: vars.type.show.size.md,
  fontWeight: vars.type.ui.weight.medium,
  color: vars.color.text.primary,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const cardButtons = style({ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: '8px' });

/** Live / holder badges of a card sit in its top-right corner (no layout shift). */
export const cardBadges = style({ position: 'absolute', top: '10px', right: '10px', display: 'flex', gap: '6px' });

// The master fader has a fixed travel: the card hugs it instead of stretching an empty well down the column.
export const master = style([
  raisedCard,
  { display: 'grid', justifyItems: 'center', alignSelf: 'start', gap: '10px', padding: '14px' },
]);

export const safety = style({ display: 'flex', gap: '14px', justifyContent: 'center', flexWrap: 'wrap' });

export const lockedNote = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.muted });
