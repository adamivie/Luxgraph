import { style } from '@vanilla-extract/css';

import { focusRing, raisedCard } from '../recipes.css';
import { vars } from '../tokens.css';

/** Inspector group: raised card, elevation 2 (07 §7.2 "inspector groups"). */
export const section = style([
  raisedCard,
  {
    display: 'flex',
    flexDirection: 'column',
    minWidth: 0,
  },
]);

export const header = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  minHeight: '30px',
  padding: '0 6px 0 2px',
  backgroundImage: vars.texture.headerSheen,
  borderTopLeftRadius: 'inherit',
  borderTopRightRadius: 'inherit',
  selectors: {
    '[data-open] > &': { borderBottom: `1px solid ${vars.color.border.faint}` },
  },
});

/** The disclosure button: chevron + title (the whole title is the hit target). */
export const toggle = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  flex: '1 1 auto',
  minWidth: 0,
  minHeight: vars.touch.buildTarget,
  padding: '0 6px',
  border: 'none',
  borderRadius: vars.radius.sm,
  background: 'transparent',
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.strong,
  textAlign: 'left',
  cursor: 'pointer',
  outline: 'none',
  selectors: {
    '&:focus-visible': focusRing,
    '&:hover': { color: vars.color.accent.focus },
  },
});

export const chevron = style({
  flex: 'none',
  width: '10px',
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
  transitionProperty: 'transform',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    '[aria-expanded="true"] > &': { transform: 'rotate(90deg)' },
  },
});

export const title = style({
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const actions = style({
  display: 'flex',
  alignItems: 'center',
  gap: '4px',
  flex: 'none',
});

/** Two-column property grid: label column sized to content (≤ 40 %), control column fills. */
export const body = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(72px, max-content) minmax(0, 1fr)',
  alignItems: 'center',
  columnGap: '10px',
  rowGap: '6px',
  padding: '8px 10px 10px',
  selectors: {
    '&[hidden]': { display: 'none' },
  },
});

export const row = style({ display: 'contents' });

export const label = style({
  maxWidth: '160px',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
});

export const control = style({
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'stretch',
  gap: '2px',
  minWidth: 0,
});

export const hint = style({
  margin: 0,
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.xs,
});

/** Content spanning both columns (lists, previews, notes). */
export const wide = style({ gridColumn: '1 / -1', minWidth: 0 });
