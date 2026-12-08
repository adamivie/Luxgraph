import { style } from '@vanilla-extract/css';

import { raisedCard, vars } from '@/design';

export const screen = style({
  display: 'grid',
  placeItems: 'center',
  height: '100%',
  padding: '24px',
  boxSizing: 'border-box',
  overflow: 'auto',
});

export const card = style({ display: 'grid', gap: '16px', width: 'min(520px, 100%)' });

export const form = style({ display: 'grid', gap: '12px' });

export const inline = style({ display: 'flex', gap: '8px', alignItems: 'end' });

export const grow = style({ flex: '1 1 auto', minWidth: 0 });

export const statusLine = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const divider = style({ height: '1px', backgroundColor: vars.color.border.faint });

export const rowLabel = style({ flex: '0 0 auto', color: vars.color.text.muted });

/** The web first-run "Name this Studio" prompt: the name form, raised as a card of its own. */
export const prompt = style([raisedCard, { display: 'grid', gap: '12px', padding: '14px 16px' }]);

export const promptTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.md,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});
