import { style } from '@vanilla-extract/css';

import { glassPanel, vars, well } from '@/design';

export const topBar = style([
  glassPanel,
  {
    position: 'relative',
    display: 'flex',
    alignItems: 'center',
    gap: '8px',
    minWidth: 0,
    padding: '6px 10px',
    zIndex: vars.z.safety,
  },
]);

export const brand = style({
  fontWeight: vars.type.ui.weight.strong,
  fontSize: vars.type.ui.size.md,
  color: vars.color.text.primary,
  letterSpacing: '0.02em',
  whiteSpace: 'nowrap',
  '@media': { '(max-width: 1600px)': { display: 'none' } },
});

export const projectButton = style({ maxWidth: '220px' });

export const projectName = style({ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });

export const dirtyDot = style({ color: vars.color.state.warn, marginLeft: '4px' });

export const cluster = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  flexShrink: 1,
  minWidth: 0,
  overflow: 'hidden',
});

export const transport = style([
  well,
  {
    display: 'flex',
    alignItems: 'center',
    gap: '6px',
    padding: '3px 6px',
    flexShrink: 0,
  },
]);

export const beat = style({
  minWidth: '56px',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.md,
  color: vars.color.text.primary,
  textAlign: 'center',
});

export const bpm = style({ width: '72px' });

export const safety = style({
  position: 'relative',
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  flexShrink: 0,
  zIndex: vars.z.safety,
});

export const spacer = style({ flex: '1 1 0', minWidth: 0 });

export const statusBar = style([
  glassPanel,
  {
    display: 'flex',
    alignItems: 'center',
    gap: '14px',
    minWidth: 0,
    padding: '3px 12px',
    fontSize: vars.type.ui.size.xs,
    color: vars.color.text.muted,
  },
]);

export const statusItem = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  whiteSpace: 'nowrap',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
});

export const statusLink = style({
  color: vars.color.text.secondary,
  textDecoration: 'none',
  selectors: { '&:hover': { color: vars.color.text.primary, textDecoration: 'underline' } },
});

export const banners = style({ display: 'grid', gap: '6px' });

/** Presence avatar stack (07 §6.3): overlapping initials, newest last. */
export const presence = style({ display: 'flex', alignItems: 'center', gap: '2px', marginRight: '8px' });

export const presenceMore = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted, marginLeft: '4px' });
