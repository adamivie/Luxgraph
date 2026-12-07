import { style } from '@vanilla-extract/css';

import { glassPanel, raisedCard } from './recipes.css';
import { vars } from './tokens.css';

export const page = style({
  minHeight: '100%',
  padding: '24px',
  display: 'grid',
  gap: '16px',
  alignContent: 'start',
  backgroundColor: vars.color.base[0],
});

export const header = style({
  display: 'flex',
  alignItems: 'baseline',
  gap: '16px',
});

export const title = style({
  margin: 0,
  fontSize: vars.type.ui.size.xl,
  fontWeight: vars.type.ui.weight.strong,
});

export const section = style([glassPanel, { padding: '16px' }]);

export const sectionTitle = style({
  margin: '0 0 12px',
  fontSize: vars.type.ui.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.secondary,
});

export const swatchGrid = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fill, minmax(200px, 1fr))',
  gap: '8px',
});

export const swatch = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateColumns: 'auto 1fr',
    gridTemplateRows: 'auto auto',
    columnGap: '10px',
    alignItems: 'center',
    padding: '8px',
  },
]);

export const chip = style({
  gridRow: '1 / span 2',
  width: '28px',
  height: '28px',
  borderRadius: vars.radius.sm,
  border: `1px solid ${vars.color.border.hi}`,
});

export const swatchName = style({
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.primary,
});

export const swatchValue = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  fontFeatureSettings: vars.type.mono.features,
  color: vars.color.text.muted,
});
