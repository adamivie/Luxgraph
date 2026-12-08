/**
 * Add controller sheet (M1c-C1 §3.10): a two-column field grid on the dialog's
 * black glass, inset wells for inputs, hints and errors under each field.
 * Tokens and recipes only.
 *
 * Owner: polish agent.
 */

import { style } from '@vanilla-extract/css';

import { vars } from '@/design';

export const grid = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
  gap: '12px 14px',
  minWidth: 'min(440px, 80vw)',
});

export const wide = style({ gridColumn: '1 / -1' });

export const field = style({ display: 'grid', gap: '5px', minWidth: 0, alignContent: 'start' });

export const label = style({
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.medium,
  color: vars.color.text.secondary,
});

export const hint = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted, margin: 0 });

export const error = style({ fontSize: vars.type.ui.size.xs, color: vars.color.state.error, margin: 0 });

export const summary = style({
  gridColumn: '1 / -1',
  margin: 0,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const template = style({
  gridColumn: '1 / -1',
  margin: 0,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.muted,
});
