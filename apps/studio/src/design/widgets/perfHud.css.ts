import { style } from '@vanilla-extract/css';

import { focusRing, glassFloating } from '../recipes.css';
import { vars } from '../tokens.css';

/** Compact floating glass card (elevation 3). */
export const hud = style([
  glassFloating,
  {
    display: 'flex',
    flexDirection: 'column',
    gap: '6px',
    width: '200px',
    padding: '8px 10px 10px',
    borderRadius: vars.radius.lg,
  },
]);

export const header = style({
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
});

export const title = style({
  margin: 0,
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.06em',
  textTransform: 'uppercase',
});

export const close = style({
  display: 'inline-grid',
  placeItems: 'center',
  width: vars.touch.buildTarget,
  height: vars.touch.buildTarget,
  padding: 0,
  border: 'none',
  borderRadius: vars.radius.sm,
  background: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  cursor: 'pointer',
  selectors: {
    '&:hover': { color: vars.color.text.primary },
    '&:focus-visible': focusRing,
  },
});

export const waiting = style({ margin: 0, color: vars.color.text.muted, fontSize: vars.type.ui.size.sm });

export const rows = style({
  display: 'grid',
  gridTemplateColumns: 'auto 1fr',
  columnGap: '10px',
  rowGap: '2px',
  margin: 0,
});

export const row = style({ display: 'contents' });

export const label = style({
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
});

const stateColor = (state: keyof typeof vars.color.state) => ({
  [`[data-state="${state}"] &`]: { color: vars.color.state[state] },
  [`[data-palette="cvd"] [data-state="${state}"] &`]: { color: vars.color.stateCvd[state] },
});

export const value = style({
  display: 'flex',
  justifyContent: 'flex-end',
  gap: '4px',
  margin: 0,
  color: vars.color.text.primary,
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  textAlign: 'right',
});

export const glyph = style({
  selectors: {
    ...stateColor('ok'),
    ...stateColor('warn'),
    ...stateColor('error'),
  },
});
