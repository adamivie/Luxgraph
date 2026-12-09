/**
 * Graph canvas styles (07 §8.1, §7): the canvas elevation with a dot grid
 * that moves with the viewport, raised black-glass node cards (pre-composited
 * fill, no backdrop blur: 500 cards cost no compositor blur), type-coloured
 * port handles, converter glyph chips, the floating glass minimap, marquee
 * and toolbar. Colours, shadows and filters only from tokens; low-FX drops
 * glows and lifts, reduced motion drops transitions.
 *
 * Owner: canvas agent.
 */

import { createVar, globalStyle, style, styleVariants } from '@vanilla-extract/css';

import {
  focusRing,
  glassFloating,
  raisedCard,
  reducedMotionQuery,
  reducedMotionSetting,
  vars,
  visuallyHidden,
} from '@/design';

import { MINIMAP_BOX, NODE_METRICS, REROUTE_SIZE } from './metrics';

/** Category accent of a card (set inline from `categoryLook`). */
export const accentVar = createVar('node-accent');
/** Port colour of a handle / glyph (set inline from `tokens.color.port`). */
export const portVar = createVar('port-color');
/** Dot-grid spacing and offset (screen px), written imperatively on pan/zoom. */

const plainButton = {
  appearance: 'none',
  border: 'none',
  background: 'none',
  padding: 0,
  margin: 0,
  font: 'inherit',
  color: 'inherit',
  cursor: 'pointer',
} as const;

const noMotion = {
  [reducedMotionSetting]: { transition: 'none' },
} as const;

// ------------------------------------------------------------------ canvas

/** The dot grid (canvas background at rest, `gridMotion` layer while the viewport moves: gridMotion.ts). */
const gridImage = `radial-gradient(circle at 1px 1px, ${vars.color.border.hi} 1px, transparent 1.5px)`;

export const canvas = style({
  position: 'relative',
  overflow: 'hidden',
  minHeight: 0,
  minWidth: 0,
  height: '100%',
  borderRadius: vars.radius.lg,
  border: `1px solid ${vars.color.border.faint}`,
  backgroundColor: vars.color.base[1],
  backgroundImage: gridImage,
  // Size and position follow the viewport; set inline by gridMotion.ts (plain properties, not
  // inherited custom properties, so a pan never restyles the cards below).
  backgroundSize: '24px 24px',
  backgroundPosition: '0px 0px',
  touchAction: 'none',
  userSelect: 'none',
  outline: 'none',
  cursor: 'default',
  selectors: {
    '&:focus-visible': { outline: `2px solid ${vars.focus.color}`, outlineOffset: '-2px' },
    '&[data-interaction="pan"]': { cursor: 'grabbing' },
    '&[data-interaction="drag-nodes"]': { cursor: 'grabbing' },
    '&[data-interaction="cut-wires"]': { cursor: 'crosshair' },
    '&[data-drop="none"]': { cursor: 'not-allowed' },
  },
});

export const wires = style({
  position: 'absolute',
  inset: 0,
  width: '100%',
  height: '100%',
  pointerEvents: 'none',
});

/** The grid while the viewport moves: its own compositor layer, moved by a transform (gridMotion.ts). */
export const gridMotion = style({
  position: 'absolute',
  display: 'none',
  pointerEvents: 'none',
  backgroundImage: gridImage,
  backgroundRepeat: 'repeat',
  willChange: 'transform',
});

/** The wire `<canvas>` inside `wires` (created by `wireHost.ts`). */
export const wireCanvas = style({
  position: 'absolute',
  inset: 0,
  width: '100%',
  height: '100%',
  display: 'block',
});

export const nodeLayer = style({
  position: 'absolute',
  left: 0,
  top: 0,
  width: 0,
  height: 0,
  transformOrigin: '0 0',
  willChange: 'transform',
});

/** Inert box spanning the graph bounds inside the node layer (NodeLayer: keeps the cards one compositor layer). */
export const layerExtent = style({ position: 'absolute', pointerEvents: 'none' });

export const overlay = style({ position: 'absolute', inset: 0, pointerEvents: 'none' });

export const marquee = style({
  position: 'absolute',
  border: `1px solid ${vars.color.accent.ui}`,
  backgroundColor: `color-mix(in srgb, ${vars.color.accent.ui} 10%, transparent)`,
  borderRadius: vars.radius.xs,
  pointerEvents: 'none',
});

export const cutPath = style({ position: 'absolute', inset: 0, width: '100%', height: '100%', pointerEvents: 'none' });

globalStyle(`${cutPath} polyline`, {
  fill: 'none',
  stroke: vars.color.state.error,
  strokeWidth: 1.5,
  strokeDasharray: '4 3',
});

export const help = style([visuallyHidden]);

export const empty = style({
  position: 'absolute',
  inset: 0,
  display: 'grid',
  placeItems: 'center',
  pointerEvents: 'none',
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.md,
  textAlign: 'center',
});

export const emptyInner = style({ display: 'grid', gap: '6px', maxWidth: '340px' });

export const kbd = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
  padding: '1px 5px',
  borderRadius: vars.radius.xs,
  border: `1px solid ${vars.color.border.normal}`,
});

// ------------------------------------------------------------------ node cards

export const card = style([
  raisedCard,
  {
    position: 'absolute',
    left: 0,
    top: 0,
    boxSizing: 'border-box',
    color: vars.color.text.primary,
    fontSize: vars.type.ui.size.sm,
    transitionProperty: 'box-shadow, opacity',
    transitionDuration: vars.motion.duration.fast,
    transitionTimingFunction: vars.motion.easing.standard,
    outline: 'none',
    vars: { [accentVar]: vars.color.text.muted },
    selectors: {
      '&:focus-visible': focusRing,
      '&[data-selected="true"]': {
        borderColor: vars.color.accent.ui,
        outline: `1px solid ${vars.color.accent.ui}`,
        outlineOffset: '1px',
        boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raisedHover}`,
      },
      '&[data-bypassed="true"]': { opacity: 0.55 },
      '&[data-ghost="create"]': {
        opacity: 0.7,
        borderStyle: 'dashed',
        borderColor: vars.color.state.ghost,
      },
      '&[data-ghost="remove"]': { opacity: 0.4 },
      // Perf overlay heat (07 §8.8 R9): a tinted edge; the badge's glow chip and number carry the rest.
      '&[data-perf-heat="cool"]': { borderColor: vars.color.state.ok },
      '&[data-perf-heat="warm"]': { borderColor: vars.color.state.warn },
      '&[data-perf-heat="hot"]': { borderColor: vars.color.state.error },
      // Nodes fused into one kernel share a bracket outline.
      '&[data-perf-kernel]': {
        outline: `1px dashed ${vars.color.state.info}`,
        outlineOffset: '4px',
      },
      '&[data-dragging="true"]': { zIndex: 2, boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.floating}` },
      ...noMotion,
    },
    '@media': { [reducedMotionQuery]: { transition: 'none' } },
  },
]);

export const cardHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  height: `${String(NODE_METRICS.header)}px`,
  padding: `0 ${String(NODE_METRICS.padding)}px`,
  boxSizing: 'border-box',
  borderBottom: `1px solid ${vars.color.border.faint}`,
  borderTopLeftRadius: 'inherit',
  borderTopRightRadius: 'inherit',
  backgroundImage: `linear-gradient(180deg, color-mix(in srgb, ${accentVar} 16%, transparent), transparent)`,
  selectors: {
    [`${card}[data-collapsed="true"] &`]: { borderBottom: 'none' },
  },
});

export const chip = style({
  flex: '0 0 auto',
  width: '14px',
  textAlign: 'center',
  fontSize: vars.type.ui.size.sm,
  color: accentVar,
});

export const title = style({
  flex: '1 1 auto',
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  fontWeight: vars.type.ui.weight.medium,
  fontSize: vars.type.ui.size.sm,
});

export const headerGlyph = styleVariants({
  error: { color: vars.color.state.error, fontSize: vars.type.ui.size.xs },
  bypass: { color: vars.color.state.warn, fontSize: vars.type.ui.size.xs },
  subgraph: { color: vars.color.text.secondary, fontSize: vars.type.ui.size.xs },
  pinned: { color: vars.color.accent.ui, fontSize: vars.type.ui.size.xs },
  busy: { color: vars.color.state.ghost, fontSize: vars.type.ui.size.xs },
});

export const cardButton = style({
  ...plainButton,
  flex: '0 0 auto',
  display: 'grid',
  placeItems: 'center',
  width: '20px',
  height: '20px',
  borderRadius: vars.radius.sm,
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.xs,
  selectors: {
    '&:hover': { color: vars.color.text.primary, backgroundColor: vars.color.border.faint },
    '&:focus-visible': focusRing,
    '&[aria-pressed="true"]': { color: vars.color.state.warn },
    '&:disabled': { cursor: 'not-allowed', opacity: 0.5 },
  },
});

export const thumb = style({
  position: 'absolute',
  borderRadius: vars.radius.sm,
  overflow: 'hidden',
  backgroundColor: vars.color.well.fill,
  boxShadow: vars.shadow.wellInset,
});

export const row = style({
  position: 'absolute',
  left: 0,
  right: 0,
  display: 'flex',
  alignItems: 'center',
  padding: `0 ${String(NODE_METRICS.padding + 6)}px`,
  boxSizing: 'border-box',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  whiteSpace: 'nowrap',
  pointerEvents: 'none',
});

export const rowIn = style({ justifyContent: 'flex-start' });
export const rowOut = style({ justifyContent: 'flex-end' });
export const rowParam = style({ justifyContent: 'flex-start', color: vars.color.text.muted, fontStyle: 'italic' });

export const rowLabel = style({ overflow: 'hidden', textOverflow: 'ellipsis', maxWidth: '45%' });

export const rowSuffix = style({
  marginLeft: '3px',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.muted,
});

export const unknownNote = style({
  position: 'absolute',
  left: `${String(NODE_METRICS.padding)}px`,
  right: `${String(NODE_METRICS.padding)}px`,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.state.error,
});

export const badgeSlot = style({ position: 'absolute', top: '-8px', right: '-8px', zIndex: 1 });

export const dot = style({
  position: 'absolute',
  left: 0,
  top: 0,
  width: `${String(REROUTE_SIZE)}px`,
  height: `${String(REROUTE_SIZE)}px`,
  borderRadius: '50%',
  boxSizing: 'border-box',
  border: `2px solid ${portVar}`,
  backgroundColor: vars.color.base[0],
  outline: 'none',
  cursor: 'grab',
  vars: { [portVar]: vars.color.text.muted },
  selectors: {
    '&:focus-visible': focusRing,
    '&[data-selected="true"]': { outline: `2px solid ${vars.color.accent.ui}`, outlineOffset: '1px' },
  },
});

// ------------------------------------------------------------------ ports

export const port = style({
  ...plainButton,
  position: 'absolute',
  width: '14px',
  height: '14px',
  marginLeft: '-7px',
  marginTop: '-7px',
  display: 'grid',
  placeItems: 'center',
  borderRadius: '50%',
  cursor: 'crosshair',
  vars: { [portVar]: vars.color.text.muted },
  selectors: {
    '&:focus-visible': focusRing,
    '&[data-drop="exact"], &[data-drop="promote"]': { outline: `2px solid ${portVar}`, outlineOffset: '1px' },
    '&[data-drop="auto"]': { outline: `2px solid ${portVar}`, outlineOffset: '3px' },
    '&[data-drop="explicit"]': { outline: `1.5px dashed ${portVar}`, outlineOffset: '1px' },
    '&[data-drop="none"]': { opacity: 0.3, cursor: 'not-allowed' },
    '&[data-required="true"]::after': {
      content: '""',
      position: 'absolute',
      inset: '-3px',
      borderRadius: '50%',
      border: `1px solid ${vars.color.state.error}`,
    },
  },
});

export const portSvg = style({ width: '12px', height: '12px', display: 'block', overflow: 'visible' });

globalStyle(`${portSvg} .shape`, {
  fill: vars.color.base[0],
  stroke: portVar,
  strokeWidth: 1.6,
});

globalStyle(`${port}[data-connected="true"] ${portSvg} .shape`, {
  fill: portVar,
});

globalStyle(`${portSvg} .mark`, { fill: 'none', stroke: portVar, strokeWidth: 1.4 });
globalStyle(`${port}[data-connected="true"] ${portSvg} .mark`, { stroke: vars.color.base[0] });

export const dropGlyph = style({
  position: 'absolute',
  left: '14px',
  top: '-10px',
  fontSize: vars.type.ui.size.xs,
  color: portVar,
  pointerEvents: 'none',
  whiteSpace: 'nowrap',
});

// ------------------------------------------------------------------ converter glyphs

export const glyphLayer = style({ position: 'absolute', inset: 0, pointerEvents: 'none' });

export const glyph = style({
  ...plainButton,
  position: 'absolute',
  left: 0,
  top: 0,
  minWidth: '22px',
  height: '20px',
  padding: '0 5px',
  marginLeft: '-11px',
  marginTop: '-10px',
  display: 'grid',
  placeItems: 'center',
  borderRadius: vars.radius.pill,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.primary,
  backgroundColor: vars.color.glass.fillStrong,
  border: `1px solid ${vars.color.border.hi}`,
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
  pointerEvents: 'auto',
  selectors: {
    '&:hover': { borderColor: vars.color.accent.ui },
    '&:focus-visible': focusRing,
    '&[data-lossy="true"]': { color: vars.color.state.warn, borderColor: vars.color.state.warn },
    '&[data-preview="true"]': { pointerEvents: 'none', borderStyle: 'dashed' },
  },
});

// ------------------------------------------------------------------ minimap

export const minimap = style([
  glassFloating,
  {
    position: 'absolute',
    right: `${String(MINIMAP_BOX.inset)}px`,
    bottom: `${String(MINIMAP_BOX.inset)}px`,
    width: `${String(MINIMAP_BOX.w)}px`,
    height: `${String(MINIMAP_BOX.h)}px`,
    padding: '6px',
    boxSizing: 'border-box',
    borderRadius: vars.radius.lg,
    animation: 'none',
    transitionProperty: 'opacity, visibility',
    transitionDuration: vars.motion.duration.base,
    transitionTimingFunction: vars.motion.easing.release,
    selectors: {
      // A card is under it: step aside so the card and its ports stay reachable (C1 §6.3).
      '&[data-yielded]': { opacity: 0, visibility: 'hidden', pointerEvents: 'none' },
      [reducedMotionSetting]: { transitionDuration: '0s' },
    },
    '@media': { [reducedMotionQuery]: { transitionDuration: '0s' } },
  },
]);

export const minimapCanvas = style({
  display: 'block',
  width: '100%',
  height: '100%',
  cursor: 'pointer',
  borderRadius: vars.radius.md,
  outline: 'none',
  selectors: { '&:focus-visible': focusRing },
});

// ------------------------------------------------------------------ toolbar

export const toolbar = style([
  glassFloating,
  {
    position: 'absolute',
    left: '12px',
    bottom: '12px',
    display: 'flex',
    alignItems: 'center',
    gap: '4px',
    padding: '4px',
    borderRadius: vars.radius.lg,
    animation: 'none',
  },
]);

export const toolButton = style({
  ...plainButton,
  height: '26px',
  minWidth: '26px',
  padding: '0 8px',
  borderRadius: vars.radius.md,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  selectors: {
    '&:hover': { color: vars.color.text.primary, backgroundColor: vars.color.border.faint },
    '&:focus-visible': focusRing,
    '&[aria-pressed="true"]': { color: vars.color.accent.ui },
  },
});

export const zoomReadout = style({
  minWidth: '44px',
  textAlign: 'center',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.muted,
});

// ------------------------------------------------------------------ mode layout

export const mode = style({
  display: 'grid',
  gridTemplateRows: 'auto auto minmax(0, 1fr) auto',
  gap: '8px',
  height: '100%',
  minHeight: 0,
  padding: '10px 12px',
  boxSizing: 'border-box',
});

export const modeHeader = style({ display: 'flex', alignItems: 'center', gap: '10px', minWidth: 0, flexWrap: 'wrap' });

export const modeTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const modeMeta = style({
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.muted,
  fontVariantNumeric: 'tabular-nums',
  whiteSpace: 'nowrap',
});

export const spacer = style({ flex: '1 1 auto' });

export const canvasArea = style({ position: 'relative', minHeight: 0, minWidth: 0, display: 'flex', gap: '8px' });

export const canvasMain = style({ position: 'relative', flex: '1 1 auto', minWidth: 0, minHeight: 0 });

export const ghostLayer = style({ position: 'absolute', inset: 0, pointerEvents: 'none' });

export const modeEmpty = style({
  display: 'grid',
  placeItems: 'center',
  height: '100%',
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.md,
});

export const modeEmptyInner = style({ display: 'grid', gap: '10px', justifyItems: 'center', textAlign: 'center' });

// ------------------------------------------------------------------ explicit converter offer

export const offer = style([
  glassFloating,
  {
    position: 'absolute',
    display: 'grid',
    gap: '8px',
    padding: '10px 12px',
    maxWidth: '280px',
    borderRadius: vars.radius.lg,
    transform: 'translate(12px, 12px)',
  },
]);

export const offerText = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.secondary });

export const offerActions = style({ display: 'flex', gap: '6px', justifyContent: 'flex-end' });

export const working = style({
  padding: '0 6px',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.state.ghost,
});

// ------------------------------------------------------------------ perf harness (/__perf/graph)

export const perfPage = style({
  position: 'fixed',
  inset: 0,
  display: 'flex',
  background: vars.color.base[0],
  color: vars.color.text.primary,
});

export const perfHud = style([
  glassFloating,
  {
    position: 'absolute',
    top: '8px',
    left: '8px',
    zIndex: 3,
    padding: '6px 10px',
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.sm,
    pointerEvents: 'none',
  },
]);
