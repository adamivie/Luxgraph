import { style } from '@vanilla-extract/css';

import { glassPanel, vars } from '@/design';

export const root = style({
  display: 'grid',
  gridTemplateRows: 'auto 1fr',
  gap: '8px',
  height: '100%',
  padding: '8px',
  backgroundColor: vars.color.base[0],
});

export const topBar = style([
  glassPanel,
  {
    display: 'flex',
    alignItems: 'center',
    gap: '16px',
    padding: '6px 12px',
    zIndex: vars.z.safety,
  },
]);

export const brand = style({
  fontWeight: vars.type.ui.weight.strong,
  fontSize: vars.type.ui.size.lg,
  color: vars.color.text.primary,
  letterSpacing: '0.02em',
});

export const tabs = style({
  display: 'flex',
  gap: '4px',
});

export const tab = style({
  minHeight: vars.touch.buildTarget,
  padding: '4px 12px',
  border: 'none',
  borderRadius: vars.radius.sm,
  background: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  cursor: 'pointer',
  transitionProperty: 'color, background-color',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    '&:hover': { color: vars.color.text.primary },
    '&[aria-selected="true"]': {
      color: vars.color.text.primary,
      backgroundColor: vars.color.glass.fillRaised,
    },
  },
});

export const main = style([
  glassPanel,
  {
    display: 'grid',
    placeItems: 'center',
    color: vars.color.text.muted,
  },
]);

export const spacer = style({ flex: 1 });
