import { style } from '@vanilla-extract/css';

import { vars, well } from '@/design';

export const panel = style({
  display: 'grid',
  gridTemplateRows: 'auto minmax(0, 1fr)',
  gap: '8px',
  minHeight: 0,
  height: '100%',
  padding: '8px 10px',
  boxSizing: 'border-box',
});

export const toolbar = style({ display: 'flex', alignItems: 'center', gap: '6px', minWidth: 0 });

export const group = style({ display: 'grid', gap: '4px', marginBottom: '10px' });

export const rowMeta = style({
  marginLeft: 'auto',
  flexShrink: 0,
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.muted,
});

export const severity = style({
  flexShrink: 0,
  width: '14px',
  textAlign: 'center',
  selectors: {
    '&[data-severity="Error"]': { color: vars.color.state.error },
    '&[data-severity="Warning"]': { color: vars.color.state.warn },
    '&[data-severity="Info"]': { color: vars.color.state.info },
  },
});

export const diagText = style({ display: 'grid', gap: '2px', minWidth: 0 });

export const code = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.muted,
});

export const props = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(80px, auto) minmax(0, 1fr)',
  gap: '6px 12px',
  margin: 0,
  fontSize: vars.type.ui.size.sm,
});

export const propKey = style({ color: vars.color.text.muted });

export const propValue = style([
  well,
  {
    margin: 0,
    padding: '2px 8px',
    minWidth: 0,
    overflow: 'hidden',
    textOverflow: 'ellipsis',
    whiteSpace: 'nowrap',
    fontFamily: vars.type.mono.family,
    fontFeatureSettings: vars.type.mono.features,
    fontSize: vars.type.mono.size.sm,
    color: vars.color.text.primary,
  },
]);

export const hint = style({ margin: 0, fontSize: vars.type.ui.size.sm, color: vars.color.text.muted, lineHeight: 1.5 });
