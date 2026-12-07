import { style } from '@vanilla-extract/css';

import { focusRing, glassPanel, vars } from '@/design';

export const dock = style({
  display: 'flex',
  minHeight: 0,
  minWidth: 0,
  height: '100%',
});

export const center = style({
  display: 'flex',
  flexDirection: 'column',
  flex: '1 1 auto',
  minWidth: 0,
  minHeight: 0,
});

export const main = style([
  glassPanel,
  {
    position: 'relative',
    flex: '1 1 auto',
    minHeight: 0,
    minWidth: 0,
    overflow: 'hidden',
  },
]);

export const area = style([
  glassPanel,
  {
    display: 'grid',
    gridTemplateRows: 'auto minmax(0, 1fr)',
    flex: '0 0 auto',
    minHeight: 0,
    minWidth: 0,
    overflow: 'hidden',
  },
]);

export const areaHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '4px',
  padding: '4px 4px 0 8px',
  minWidth: 0,
  borderBottom: `1px solid ${vars.color.border.faint}`,
});

export const areaTabs = style({ flex: '1 1 auto', minWidth: 0, overflow: 'hidden' });

export const areaBody = style({ minHeight: 0, minWidth: 0, overflow: 'hidden' });

export const splitter = style({
  position: 'relative',
  flex: '0 0 8px',
  touchAction: 'none',
  outline: 'none',
  selectors: {
    '&[aria-orientation="vertical"]': { cursor: 'col-resize' },
    '&[aria-orientation="horizontal"]': { cursor: 'row-resize' },
    '&::after': {
      content: '""',
      position: 'absolute',
      borderRadius: vars.radius.sm,
      backgroundColor: 'transparent',
      transitionProperty: 'background-color',
      transitionDuration: vars.motion.duration.fast,
    },
    '&[aria-orientation="vertical"]::after': { top: '30%', bottom: '30%', left: '3px', width: '2px' },
    '&[aria-orientation="horizontal"]::after': { left: '30%', right: '30%', top: '3px', height: '2px' },
    '&:hover::after, &[data-dragging="true"]::after': { backgroundColor: vars.color.border.hi },
    '&:focus-visible::after': { backgroundColor: vars.color.accent.focus },
    '&:focus-visible': focusRing,
  },
});
