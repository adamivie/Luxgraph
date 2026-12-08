/**
 * Perform mode styles (07 §13): black-glass raised strips on the mode
 * background, glowing track chips, inset meter wells. Colours and shadows come
 * from the design tokens and recipes only.
 *
 * Owner: design agent.
 */

import { globalStyle, style, styleVariants } from '@vanilla-extract/css';

import { glassPanel, raisedCard, vars, well } from '@/design';

export const root = style({
  display: 'grid',
  gridTemplateRows: 'auto minmax(0, 1fr)',
  gap: '12px',
  minHeight: 0,
  height: '100%',
  padding: '12px 14px',
  boxSizing: 'border-box',
  // The body stacks the preview under the mixer when the mode is narrow (a tablet, side panels open).
  containerType: 'inline-size',
});

/**
 * Shared strip rows (C1 polish: every fader the same height). Every strip — track, bus,
 * master — lays its parts on the same rows; only the fader row stretches, and the rows
 * whose content varies (inserts, sends) have a fixed height and scroll inside, so a strip
 * with inserts keeps the same fader as its neighbours. Heights in px.
 */
export const STRIP_ROWS = { head: 22, top: 100, controls: 56, inserts: 124, sends: 78 } as const;

const px = (n: number): string => `${String(n)}px`;

/** Below this Perform width the docked preview moves under the mixer (strips + master + preview do not fit). */
const NARROW_PERFORM = '(max-width: 720px)';

/**
 * A strip's shortest usable height: its fixed rows (sends included), a fader travel of 180 px,
 * the five row gaps, its padding and the scroller's bottom gutter. Below this the rows would
 * draw over each other.
 */
const STRIP_MIN_HEIGHT = Object.values(STRIP_ROWS).reduce((sum, row) => sum + row, 0) + 180 + 5 * 8 + 20 + 16;

export const header = style({ display: 'flex', alignItems: 'center', gap: '12px', minWidth: 0, flexWrap: 'wrap' });

export const title = style({
  margin: 0,
  fontSize: vars.type.ui.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const subtitle = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.muted });

export const headerEnd = style({ marginLeft: 'auto', display: 'flex', alignItems: 'center', gap: '8px' });

// ------------------------------------------------------------------ mixer

/** The view (mixer or clip grid) and the docked preview column beside it (07 §6.1). */
export const body = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr) auto',
  gap: '12px',
  minHeight: 0,
  '@container': {
    // Stacked, the strips keep a usable height (every row plus a fader travel) and the body
    // scrolls to the preview, rather than squeezing the strip rows over each other.
    [NARROW_PERFORM]: {
      gridTemplateColumns: 'minmax(0, 1fr)',
      gridTemplateRows: `minmax(${px(STRIP_MIN_HEIGHT)}, 1fr) auto`,
      overflowY: 'auto',
    },
  },
});

// Stacked, the preview's row keeps the preview's own height (its column has no minimum height of
// its own, so the strips' row would otherwise take every pixel and the preview would overlap them).
globalStyle(`${body} > *`, { '@container': { [NARROW_PERFORM]: { minHeight: 'auto' } } });

export const mixer = style({
  display: 'flex',
  alignItems: 'stretch',
  gap: '10px',
  minHeight: 0,
  minWidth: 0,
  paddingBottom: '6px',
});

/** Holds the strip scroller and its "more" chips (positioned over the faded edges). */
export const mixerViewport = style({
  position: 'relative',
  display: 'flex',
  flex: '0 1 auto',
  // Never narrower than one strip: in a tight mode the strips scroll, they do not vanish.
  minWidth: 'min(150px, 100%)',
  minHeight: 0,
});

/**
 * Tracks and buses: they scroll sideways; the master strip after them stays in view.
 * Overflow is visible (C1 polish): each edge with more strips past it fades out (a mask,
 * so the glass and glows fade with it), and a glass scroll thumb is always shown.
 */
export const mixerScroll = style({
  display: 'flex',
  alignItems: 'stretch',
  gap: '10px',
  flex: '1 1 auto',
  minWidth: 0,
  // Always a scrollbar (also without overflow), so the master dock below can reserve the same
  // height and every fader lines up (C1 polish).
  overflowX: 'scroll',
  overflowY: 'hidden',
  paddingBottom: '10px',
  scrollbarWidth: 'thin',
  scrollbarColor: `${vars.color.border.hi} ${vars.color.well.fill}`,
  selectors: {
    '&[data-fade="start"]': { maskImage: vars.texture.maskFadeStart, WebkitMaskImage: vars.texture.maskFadeStart },
    '&[data-fade="end"]': { maskImage: vars.texture.maskFadeEnd, WebkitMaskImage: vars.texture.maskFadeEnd },
    '&[data-fade="both"]': { maskImage: vars.texture.maskFadeBoth, WebkitMaskImage: vars.texture.maskFadeBoth },
  },
});

/**
 * The master strip's column: the same bottom padding and the same (invisible) thin scrollbar
 * as the strip scroller, so the master is exactly as tall as the strips and its fader lines up
 * with theirs whatever the platform's scrollbar thickness. The side padding keeps its glow.
 */
export const masterDock = style({
  display: 'flex',
  alignItems: 'stretch',
  flex: '0 0 auto',
  overflowX: 'scroll',
  overflowY: 'hidden',
  padding: '0 4px 10px',
  margin: '0 -4px',
  scrollbarWidth: 'thin',
  scrollbarColor: 'transparent transparent',
});

/**
 * "N more →": floats over a faded edge at the strips' name row, clear of the faders and meters
 * (a chip over the fader travel would take the drag of the strip under it).
 */
export const moreChip = style({
  position: 'absolute',
  zIndex: 1,
  top: '8px',
  whiteSpace: 'nowrap',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
});

export const moreChipStart = style({ left: '4px' });

export const moreChipEnd = style({ right: '4px' });

export const section = style({ display: 'flex', alignItems: 'stretch', gap: '10px', flex: '0 0 auto' });

export const sectionLabel = style({
  writingMode: 'vertical-rl',
  transform: 'rotate(180deg)',
  alignSelf: 'center',
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.08em',
  textTransform: 'uppercase',
  color: vars.color.text.muted,
});

export const strip = style([
  raisedCard,
  {
    position: 'relative',
    display: 'grid',
    gridTemplateAreas: '"head" "top" "fader" "controls" "inserts" "sends"',
    gridTemplateRows: [
      px(STRIP_ROWS.head),
      px(STRIP_ROWS.top),
      'minmax(0, 1fr)',
      px(STRIP_ROWS.controls),
      px(STRIP_ROWS.inserts),
      px(STRIP_ROWS.sends),
    ].join(' '),
    gridTemplateColumns: 'minmax(0, 1fr)',
    justifyItems: 'center',
    gap: '8px',
    flex: '0 0 auto',
    width: '128px',
    padding: '10px 8px 10px 14px',
    boxSizing: 'border-box',
    selectors: {
      '&[data-selected="true"]': { borderColor: vars.color.accent.ui },
      '&[data-muted="true"]': { opacity: 0.72 },
      // No buses in the mixer: no strip has sends, so the row goes (still the same for all).
      '[data-sends="none"] &': {
        gridTemplateRows: [
          px(STRIP_ROWS.head),
          px(STRIP_ROWS.top),
          'minmax(0, 1fr)',
          px(STRIP_ROWS.controls),
          px(STRIP_ROWS.inserts),
          '0px',
        ].join(' '),
        rowGap: '8px',
      },
    },
  },
]);

/** Where each part of a strip goes on the shared rows. */
export const zone = styleVariants({
  top: { gridArea: 'top', alignSelf: 'center', minHeight: 0 },
  controls: {
    gridArea: 'controls',
    display: 'grid',
    alignContent: 'start',
    justifyItems: 'center',
    gap: '8px',
    width: '100%',
    minHeight: 0,
  },
  sends: { gridArea: 'sends', width: '100%', minHeight: 0, overflowY: 'auto', overflowX: 'hidden' },
});

/** Group children sit one step in, under their group's strip. */
export const depth = styleVariants({
  0: {},
  1: { marginLeft: '8px' },
  2: { marginLeft: '16px' },
  3: { marginLeft: '24px' },
});

export const busStrip = style([strip, { width: '120px' }]);

export const masterStrip = style([strip, { width: '150px', paddingLeft: '8px' }]);

export const stripChip = style({ position: 'absolute', left: '4px', top: '10px', bottom: '10px' });

export const stripHead = style({
  gridArea: 'head',
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  width: '100%',
  minWidth: 0,
});

export const stripName = style({
  flex: '1 1 auto',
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
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const foldButton = style({
  flex: '0 0 auto',
  width: '18px',
  height: '18px',
  padding: 0,
  border: 'none',
  borderRadius: vars.radius.sm,
  background: 'none',
  color: vars.color.text.secondary,
  cursor: 'pointer',
  font: 'inherit',
  fontSize: vars.type.ui.size.xs,
});

/**
 * A strip's fader row keeps room above the travel for the fader's control badges (`L Live` and
 * "Held by …" stack there, 07 §4.7), so they never cover the knob value or the Safe chip above.
 */
export const faderRow = style({
  gridArea: 'fader',
  paddingTop: '28px',
  display: 'flex',
  alignItems: 'flex-end',
  justifyContent: 'center',
  gap: '6px',
  minHeight: 0,
  alignSelf: 'stretch',
});

export const faderSlot = style({ display: 'grid', placeItems: 'center', minHeight: 0, height: '100%' });

export const meterWell = style([well, { display: 'flex', gap: '2px', padding: '3px', alignSelf: 'center' }]);

export const buttons = style({
  position: 'relative',
  display: 'flex',
  gap: '4px',
  justifyContent: 'center',
  width: '100%',
});

/** A live override on a toggle (mute) floats above the button row, never shifting the strip. */
export const toggleBadge = style({
  position: 'absolute',
  zIndex: 1,
  bottom: 'calc(100% + 4px)',
  left: '50%',
  transform: 'translateX(-50%)',
});

export const full = style({ width: '100%' });

// ------------------------------------------------------------------ inserts / sends

/** The inserts row: title (with a count chip), then the rack, which scrolls inside the fixed row. */
export const rackZone = style({
  gridArea: 'inserts',
  display: 'grid',
  gridTemplateRows: 'auto minmax(0, 1fr)',
  gap: '4px',
  width: '100%',
  minHeight: 0,
});

export const rack = style({
  display: 'grid',
  alignContent: 'start',
  gap: '4px',
  width: '100%',
  minHeight: 0,
  margin: 0,
  padding: 0,
  listStyle: 'none',
  overflowY: 'auto',
  overflowX: 'hidden',
  scrollbarWidth: 'thin',
  scrollbarColor: `${vars.color.border.hi} transparent`,
});

/** How many inserts a strip has (the rack may show fewer and scroll). */
export const countChip = style({
  display: 'inline-grid',
  placeItems: 'center',
  minWidth: '16px',
  height: '14px',
  marginLeft: '6px',
  padding: '0 4px',
  borderRadius: vars.radius.xs,
  backgroundColor: vars.color.glass.fillSunken,
  border: `1px solid ${vars.color.border.normal}`,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  letterSpacing: 0,
  color: vars.color.text.primary,
});

export const rackTitle = style({
  display: 'flex',
  alignItems: 'center',
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.06em',
  textTransform: 'uppercase',
  color: vars.color.text.muted,
});

/** An insert: number toggle and name, then the mix knob and its value, then the actions. */
export const insert = style([
  well,
  {
    display: 'grid',
    gridTemplateColumns: 'auto minmax(0, 1fr)',
    alignItems: 'center',
    gap: '4px 8px',
    padding: '2px 4px',
    fontSize: vars.type.ui.size.xs,
    color: vars.color.text.primary,
    selectors: { '&[data-bypassed="true"]': { color: vars.color.text.muted } },
  },
]);

export const insertActions = style({ gridColumn: '1 / -1', display: 'flex', gap: '2px', justifyContent: 'flex-end' });

/** The mix knob's value beside it (the knob itself hides its text in the narrow rack). */
export const insertMix = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
});

export const insertName = style({ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });

export const empty = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted });

export const sends = style({ display: 'flex', flexWrap: 'wrap', gap: '4px', justifyContent: 'center', width: '100%' });

export const send = style({ display: 'grid', justifyItems: 'center', gap: '2px' });

export const tap = style({
  padding: '0 4px',
  border: `1px solid ${vars.color.border.faint}`,
  borderRadius: vars.radius.sm,
  background: 'none',
  color: vars.color.text.secondary,
  font: 'inherit',
  fontSize: vars.type.ui.size.xs,
  cursor: 'pointer',
});

// ------------------------------------------------------------------ master

export const masterMeters = style({ display: 'flex', gap: '6px', alignItems: 'flex-end' });

export const meterCaption = style({
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
  textAlign: 'center',
});

export const meterCol = style({ display: 'grid', justifyItems: 'center', gap: '4px' });

export const chips = style({ display: 'flex', flexWrap: 'wrap', gap: '4px', justifyContent: 'center' });

// ------------------------------------------------------------------ clip grid

export const gridWrap = style([glassPanel, { minHeight: 0, overflow: 'auto', padding: '10px' }]);

export const grid = style({ borderCollapse: 'separate', borderSpacing: '6px' });

/** A track column: every column the same width, so empty slots match the clip tiles. */
export const gridHead = style({
  width: '120px',
  minWidth: '120px',
  maxWidth: '120px',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  padding: '2px 4px',
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.medium,
  color: vars.color.text.primary,
  textAlign: 'left',
  whiteSpace: 'nowrap',
});

export const sceneHead = style({
  padding: '2px 6px',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
  textAlign: 'right',
  whiteSpace: 'nowrap',
});

export const gridNote = style({ flex: 1, minWidth: 0, fontSize: vars.type.ui.size.sm, color: vars.color.text.muted });

/** Note + selection / stop-all actions under the grid. */
export const gridFooter = style({ display: 'flex', alignItems: 'center', gap: '8px', marginTop: '8px' });

/** Live thumbnail / poster canvas inside a clip tile (07 §12.3): stretched to the tile. */
export const clipThumb = style({ display: 'block', width: '100%', height: '100%', objectFit: 'cover' });

/** A playing tile without a live preview (busy or ended): a quiet glyph + words at the bottom edge. */
export const thumbNote = style({
  position: 'absolute',
  zIndex: 1,
  left: 0,
  right: 0,
  bottom: '4px',
  display: 'flex',
  justifyContent: 'center',
  alignItems: 'center',
  gap: '4px',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.secondary,
});
