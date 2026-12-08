/**
 * Desktop-only shell pieces (engine chip popover, quit dialog, engine start
 * screen) on the black-glass tokens (07 §7). No colours here: tokens only.
 *
 * Owner: desktop agent.
 */

import { style } from '@vanilla-extract/css';

import { vars, well } from '@/design';

/** Inside `GlassPopover` (which pads 12 px and caps the width at 420 px). */
export const popover = style({
  display: 'grid',
  gap: '10px',
  width: 'min(394px, calc(100vw - 48px))',
  color: vars.color.text.primary,
});

export const sentence = style({
  margin: 0,
  fontSize: vars.type.ui.size.sm,
  lineHeight: 1.5,
  color: vars.color.text.secondary,
});

export const advice = style({
  margin: 0,
  fontSize: vars.type.ui.size.sm,
  lineHeight: 1.5,
  color: vars.color.text.primary,
});

export const facts = style({
  display: 'grid',
  gridTemplateColumns: 'auto minmax(0, 1fr)',
  gap: '4px 12px',
  margin: 0,
  fontSize: vars.type.ui.size.xs,
});

export const factTerm = style({ color: vars.color.text.muted });

export const factValue = style({
  margin: 0,
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  color: vars.color.text.primary,
});

export const actions = style({ display: 'flex', flexWrap: 'wrap', gap: '8px' });

export const log = style([
  well,
  {
    margin: 0,
    padding: '8px 10px',
    maxHeight: '220px',
    overflow: 'auto',
    whiteSpace: 'pre-wrap',
    overflowWrap: 'anywhere',
    fontFamily: vars.type.mono.family,
    fontFeatureSettings: vars.type.mono.features,
    fontSize: vars.type.mono.size.sm,
    lineHeight: 1.45,
    color: vars.color.text.secondary,
    scrollbarWidth: 'thin',
    scrollbarColor: `${vars.color.border.hi} transparent`,
  },
]);

export const logHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
});

export const grow = style({ flex: 1 });

export const live = style({ margin: 0, display: 'grid', gap: '6px', padding: 0, listStyle: 'none' });

export const liveItem = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  fontSize: vars.type.ui.size.md,
  color: vars.color.text.primary,
});

export const screen = style({
  display: 'grid',
  placeItems: 'center',
  height: '100%',
  padding: '24px',
  boxSizing: 'border-box',
  overflow: 'auto',
});

export const card = style({ display: 'grid', gap: '14px', width: 'min(560px, 100%)' });

/** Keeps a chip at its own width inside a grid card. */
export const chipRow = style({ display: 'flex', justifyContent: 'flex-start' });
