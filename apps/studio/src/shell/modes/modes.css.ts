import { style } from '@vanilla-extract/css';

import { raisedCard, vars, well } from '@/design';

export const modeRoot = style({
  display: 'grid',
  gridTemplateRows: 'auto minmax(0, 1fr)',
  gap: '12px',
  minHeight: 0,
  height: '100%',
  padding: '12px 14px',
  boxSizing: 'border-box',
});

export const modeHeader = style({ display: 'flex', alignItems: 'baseline', gap: '12px', minWidth: 0 });

export const modeTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const modeSubtitle = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.muted });

// ------------------------------------------------------------------ perform

export const mixer = style({
  display: 'flex',
  alignItems: 'stretch',
  gap: '10px',
  minHeight: 0,
  overflowX: 'auto',
  overflowY: 'hidden',
  paddingBottom: '6px',
});

export const strip = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateRows: 'auto auto minmax(0, 1fr) auto auto',
    // One column exactly as wide as the strip: long track names never widen it.
    gridTemplateColumns: 'minmax(0, 1fr)',
    justifyItems: 'center',
    gap: '10px',
    flex: '0 0 auto',
    width: '118px',
    padding: '10px 8px 10px 14px',
    boxSizing: 'border-box',
    selectors: {
      '&[data-selected="true"]': { borderColor: vars.color.accent.ui },
      '&[data-muted="true"]': { opacity: 0.72 },
    },
  },
]);

/** Full-height track colour bar on the strip's left edge (prototype pad/track chips); glow = live opacity. */
export const stripChip = style({ position: 'absolute', left: '4px', top: '10px', bottom: '10px' });

export const masterStrip = style([
  strip,
  { width: '124px', paddingLeft: '8px', gridTemplateRows: 'auto minmax(0, 1fr)' },
]);

export const stripHead = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  width: '100%',
  minWidth: 0,
  padding: 0,
  border: 'none',
  background: 'none',
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.medium,
  textAlign: 'left',
  cursor: 'pointer',
});

export const stripName = style({ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });

export const stripButtons = style({ display: 'flex', gap: '4px', justifyContent: 'center', width: '100%' });

export const blendButton = style({ width: '100%' });

export const faderSlot = style({ display: 'grid', placeItems: 'center', minHeight: 0, alignSelf: 'stretch' });

// ------------------------------------------------------------------ output

export const table = style({
  width: '100%',
  borderCollapse: 'separate',
  borderSpacing: '0 4px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.primary,
});

export const th = style({
  padding: '4px 10px',
  textAlign: 'left',
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.06em',
  textTransform: 'uppercase',
  color: vars.color.text.muted,
});

export const tr = style({});

export const td = style({
  padding: '6px 10px',
  backgroundColor: vars.color.glass.fillRaised,
  borderTop: `1px solid ${vars.color.border.faint}`,
  borderBottom: `1px solid ${vars.color.border.faint}`,
  selectors: {
    '&:first-child': {
      borderLeft: `1px solid ${vars.color.border.faint}`,
      borderTopLeftRadius: vars.radius.sm,
      borderBottomLeftRadius: vars.radius.sm,
    },
    '&:last-child': {
      borderRight: `1px solid ${vars.color.border.faint}`,
      borderTopRightRadius: vars.radius.sm,
      borderBottomRightRadius: vars.radius.sm,
    },
    [`${tr}[data-selected="true"] > &`]: { borderColor: vars.color.accent.ui },
  },
});

export const monoCell = style([
  well,
  {
    display: 'inline-block',
    padding: '2px 6px',
    fontFamily: vars.type.mono.family,
    fontFeatureSettings: vars.type.mono.features,
    fontSize: vars.type.mono.size.xs,
    color: vars.color.text.secondary,
  },
]);
