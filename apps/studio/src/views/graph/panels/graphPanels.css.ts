/**
 * Node editor panel styles (07 §8, §7): the node inspector and its param
 * widgets, the palette overlay, ghost node, breadcrumb, graph picker,
 * subgraph banner, preset pads, diagnostics gutter and badges, and the live
 * thumbnail slot. Black glass, glowing accent chips, depth from the shared
 * recipes; colours, shadows and filters only from tokens.
 *
 * Owner: panels agent.
 */

import { createVar, globalStyle, keyframes, style, styleVariants } from '@vanilla-extract/css';

import { focusRing, glassFloating, glassNested, raisedCard, raisedCardInteractive, vars, well } from '@/design';

/** Accent of the element (category / preset colour), set inline from data. */
export const accentVar = createVar('graph-accent');

const mono = {
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
} as const;

const focusVisible = { '&:focus-visible': focusRing } as const;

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

// ------------------------------------------------------------------ inspector

export const inspector = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '10px',
  minWidth: 0,
  // The header reflows on the container's width (the inspector panel is resizable).
  containerType: 'inline-size',
});

/** Wide inspectors (the docked shader editor, M1c-C1) are wider than this: preview beside the editor. */
const WIDE_INSPECTOR = '(min-width: 880px)';

/**
 * Below the header, the inspector's preview side and its main side (panels, params, inputs). In
 * a narrow inspector both flow in the one column (`display: contents`); in a wide one (docked
 * at the bottom) the preview sits in a column beside the editor and params, so the code keeps
 * the dock's height instead of scrolling below the preview.
 */
export const inspectorSplit = style({
  display: 'contents',
  '@container': {
    [WIDE_INSPECTOR]: {
      display: 'grid',
      gridTemplateColumns: 'minmax(260px, 340px) minmax(0, 1fr)',
      alignItems: 'start',
      gap: '12px',
    },
  },
});

export const inspectorSide = style({
  display: 'contents',
  '@container': {
    [WIDE_INSPECTOR]: { display: 'flex', flexDirection: 'column', gap: '10px', minWidth: 0 },
  },
});

export const inspectorMain = style({
  display: 'contents',
  '@container': {
    [WIDE_INSPECTOR]: { display: 'flex', flexDirection: 'column', gap: '10px', minWidth: 0 },
  },
});

export const inspectorHeader = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateColumns: 'auto minmax(0, 1fr) auto',
    alignItems: 'center',
    gap: '8px',
    padding: '8px 10px',
    '@container': {
      // Narrow inspector: name on the first row, the actions on a row of their own.
      '(max-width: 380px)': { gridTemplateColumns: 'auto minmax(0, 1fr)' },
    },
  },
]);

export const headerMain = style({ display: 'flex', flexDirection: 'column', gap: '2px', minWidth: 0 });

export const labelInput = style([
  well,
  {
    appearance: 'none',
    border: 'none',
    minWidth: 0,
    padding: '4px 6px',
    color: vars.color.text.primary,
    fontFamily: vars.type.ui.family,
    fontSize: vars.type.ui.size.md,
    fontWeight: vars.type.ui.weight.strong,
    selectors: { ...focusVisible, '&:disabled': { color: vars.color.text.secondary } },
  },
]);

export const typeLine = style({
  ...mono,
  color: vars.color.text.muted,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const headerActions = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  flexWrap: 'wrap',
  '@container': { '(max-width: 380px)': { gridColumn: '1 / -1' } },
});

export const categoryChip = style({
  display: 'inline-grid',
  placeItems: 'center',
  width: '26px',
  height: '26px',
  borderRadius: vars.radius.md,
  color: vars.color.text.onAccent,
  backgroundColor: accentVar,
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
  fontSize: vars.type.ui.size.md,
  lineHeight: 1,
  flex: 'none',
});

export const docs = style({
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
  lineHeight: 1.45,
  margin: 0,
});

export const docsToggle = style({
  ...plainButton,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.accent.ui,
  justifySelf: 'start',
  selectors: focusVisible,
});

export const thumbFrame = style([
  well,
  {
    position: 'relative',
    overflow: 'hidden',
    borderRadius: vars.radius.md,
    aspectRatio: '16 / 9',
    width: '100%',
    // A wide inspector (the docked shader editor, M1c-C1) keeps the preview small so the editor stays in view.
    maxWidth: '320px',
  },
]);

export const summary = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.secondary, margin: 0 });

export const inputList = style({ listStyle: 'none', margin: 0, padding: 0, display: 'grid', gap: '4px' });

export const inputItem = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr) auto',
  gap: '8px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const inputType = style({ ...mono, color: vars.color.text.muted });

// ------------------------------------------------------------------ param rows

export const paramRow = style({
  display: 'grid',
  // A whole row of the inspector section's two-column grid (label | widget | badges inside).
  gridColumn: '1 / -1',
  gridTemplateColumns: 'minmax(72px, 0.8fr) minmax(0, 1.6fr) auto',
  alignItems: 'center',
  gap: '8px',
  minHeight: vars.touch.buildTarget,
  padding: '2px 0',
  selectors: {
    // Vectors get the full row under their label: three axis fields need ~3× a number's width.
    '&[data-kind^="vec"]': { gridTemplateColumns: 'minmax(0, 1fr) auto', rowGap: '4px' },
  },
});

export const paramLabel = style({
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const paramWidget = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  minWidth: 0,
  selectors: {
    [`${paramRow}[data-kind^="vec"] &`]: { gridColumn: '1 / -1', gridRow: 2 },
  },
});

export const paramBadges = style({ display: 'flex', alignItems: 'center', gap: '4px' });

const badgeBase = style({
  ...plainButton,
  display: 'inline-grid',
  placeItems: 'center',
  minWidth: '18px',
  height: '18px',
  padding: '0 4px',
  borderRadius: vars.radius.sm,
  ...mono,
  fontWeight: vars.type.ui.weight.strong,
  border: `1px solid ${vars.color.border.normal}`,
  selectors: focusVisible,
});

export const badge = styleVariants({
  live: [badgeBase, { color: vars.color.state.live, borderColor: vars.color.state.live }],
  driven: [badgeBase, { color: vars.color.port.Field, cursor: 'default' }],
  structural: [badgeBase, { color: vars.color.state.warn, cursor: 'default' }],
  exposed: [badgeBase, { color: vars.color.accent.ui, cursor: 'default' }],
});

export const valueText = style({
  ...mono,
  color: vars.color.text.primary,
  fontVariantNumeric: 'tabular-nums',
  whiteSpace: 'nowrap',
});

export const textField = style([
  well,
  {
    appearance: 'none',
    border: 'none',
    width: '100%',
    minWidth: 0,
    padding: '5px 7px',
    boxSizing: 'border-box',
    color: vars.color.text.primary,
    ...mono,
    resize: 'vertical',
    selectors: { ...focusVisible, '&:disabled': { color: vars.color.text.muted } },
  },
]);

export const vecFields = style({
  display: 'grid',
  gridAutoFlow: 'column',
  gridAutoColumns: 'minmax(0, 1fr)',
  gap: '4px',
  flex: '1 1 auto',
  minWidth: 0,
});

export const swatchButton = style({
  ...plainButton,
  display: 'inline-flex',
  alignItems: 'center',
  gap: '8px',
  borderRadius: vars.radius.md,
  padding: '2px 6px 2px 2px',
  selectors: focusVisible,
});

export const colorPopover = style({ display: 'grid', gap: '10px', padding: '12px', width: '280px' });

// ------------------------------------------------------------------ palette

export const palette = style([
  glassFloating,
  {
    position: 'absolute',
    display: 'flex',
    flexDirection: 'column',
    width: '400px',
    maxHeight: '460px',
    overflow: 'hidden',
    padding: '8px',
    gap: '6px',
  },
]);

export const paletteSearch = style([
  well,
  {
    appearance: 'none',
    border: 'none',
    padding: '8px 10px',
    color: vars.color.text.primary,
    fontFamily: vars.type.ui.family,
    fontSize: vars.type.ui.size.md,
    selectors: focusVisible,
  },
]);

export const paletteCats = style({ display: 'flex', flexWrap: 'wrap', gap: '4px' });

export const paletteCat = style({
  ...plainButton,
  padding: '3px 8px',
  borderRadius: vars.radius.pill,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  border: `1px solid ${vars.color.border.faint}`,
  selectors: {
    ...focusVisible,
    '&[aria-pressed="true"]': { color: vars.color.text.primary, borderColor: vars.color.accent.ui },
  },
});

export const paletteList = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  overflowY: 'auto',
  minHeight: 0,
  flex: '1 1 auto',
});

export const paletteRow = style({
  display: 'grid',
  gridTemplateColumns: 'auto minmax(0, 1fr) auto',
  gridTemplateRows: 'auto auto',
  columnGap: '8px',
  alignItems: 'center',
  padding: '6px 8px',
  borderRadius: vars.radius.md,
  cursor: 'pointer',
  selectors: {
    '&[aria-selected="true"]': { backgroundColor: vars.color.glass.fillRaised, boxShadow: vars.shadow.raised },
  },
});

export const paletteRowChip = style([categoryChip, { width: '22px', height: '22px', gridRow: '1 / span 2' }]);

export const paletteLabel = style({
  fontSize: vars.type.ui.size.md,
  color: vars.color.text.primary,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const paletteMark = style({
  backgroundColor: 'transparent',
  color: vars.color.accent.ui,
  fontWeight: vars.type.ui.weight.strong,
});

export const paletteSig = style({ ...mono, color: vars.color.text.muted, whiteSpace: 'nowrap' });

export const paletteDoc = style({
  gridColumn: '2 / span 2',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const dropBadge = styleVariants({
  ok: { ...mono, color: vars.color.state.ok },
  convert: { ...mono, color: vars.color.port.Frame },
  explicit: { ...mono, color: vars.color.state.warn },
});

export const paletteEmpty = style({
  padding: '16px 8px',
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.sm,
});

export const paletteHint = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted, padding: '0 4px' });

// ------------------------------------------------------------------ ghost node

export const ghostCard = style({
  position: 'absolute',
  boxSizing: 'border-box',
  borderRadius: vars.radius.md,
  border: `1.5px dashed ${vars.color.state.ghost}`,
  backgroundColor: vars.color.glass.fill,
  opacity: 0.72,
  pointerEvents: 'none',
  display: 'flex',
  flexDirection: 'column',
});

export const ghostHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  padding: '6px 8px',
  color: vars.color.state.ghost,
  fontSize: vars.type.ui.size.sm,
});

export const ghostWire = style({ position: 'absolute', overflow: 'visible', pointerEvents: 'none', left: 0, top: 0 });

export const ghostWireLabel = style({
  fill: vars.color.state.ghost,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.md,
  textAnchor: 'middle',
});

export const ghostWirePath = style({
  fill: 'none',
  stroke: vars.color.state.ghost,
  strokeWidth: 2,
  strokeDasharray: '6 4',
});

// ------------------------------------------------------------------ breadcrumb, banner, picker

export const breadcrumb = style({
  display: 'flex',
  alignItems: 'center',
  gap: '4px',
  minWidth: 0,
  flexWrap: 'wrap',
  fontSize: vars.type.ui.size.sm,
});

export const crumbList = style({
  display: 'flex',
  alignItems: 'center',
  gap: '2px',
  listStyle: 'none',
  margin: 0,
  padding: 0,
  minWidth: 0,
});

export const crumb = style({
  ...plainButton,
  padding: '3px 6px',
  borderRadius: vars.radius.sm,
  color: vars.color.text.secondary,
  maxWidth: '220px',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  selectors: {
    ...focusVisible,
    '&:hover': { color: vars.color.text.primary, backgroundColor: vars.color.glass.fillRaised },
    '&[aria-current="page"]': { color: vars.color.text.primary, fontWeight: vars.type.ui.weight.strong },
  },
});

export const crumbSep = style({ color: vars.color.text.muted, padding: '0 2px' });

export const ownerLabel = style({ color: vars.color.text.muted, whiteSpace: 'nowrap' });

export const lockGlyph = style({ color: vars.color.state.warn });

export const banner = style([
  glassNested,
  {
    display: 'flex',
    alignItems: 'center',
    gap: '10px',
    padding: '6px 10px',
    borderRadius: vars.radius.md,
    fontSize: vars.type.ui.size.sm,
    color: vars.color.text.secondary,
  },
]);

export const bannerTitle = style({ color: vars.color.text.primary, flex: '1 1 auto', minWidth: 0 });

export const pickerBody = style({ display: 'flex', flexDirection: 'column', gap: '8px', minHeight: '320px' });

/** Play-on-a-track dialog body: label / field pairs in one column. */
export const playBody = style({ display: 'flex', flexDirection: 'column', gap: '6px', minWidth: '360px' });

/** Graph picker footer: create on the left, the rest of the actions on the right. */
export const pickerFooter = style({ display: 'flex', alignItems: 'center', gap: '6px', width: '100%' });

export const pickerList = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  overflowY: 'auto',
  maxHeight: '420px',
  display: 'flex',
  flexDirection: 'column',
  gap: '2px',
});

export const pickerGroup = style({
  ...mono,
  textTransform: 'uppercase',
  letterSpacing: '0.06em',
  color: vars.color.text.muted,
  padding: '8px 8px 2px',
});

export const pickerItem = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr) auto',
  gap: '8px',
  padding: '6px 8px',
  borderRadius: vars.radius.md,
  cursor: 'pointer',
  color: vars.color.text.primary,
  selectors: {
    '&[aria-selected="true"]': { backgroundColor: vars.color.glass.fillRaised, boxShadow: vars.shadow.raised },
  },
});

export const pickerDetail = style({ ...mono, color: vars.color.text.muted, whiteSpace: 'nowrap' });

// ------------------------------------------------------------------ preset pads

export const presetBar = style({
  display: 'flex',
  alignItems: 'stretch',
  gap: '8px',
  padding: '6px 8px',
  overflowX: 'auto',
});

export const presetPad = style([
  raisedCard,
  raisedCardInteractive,
  {
    ...plainButton,
    position: 'relative',
    display: 'flex',
    alignItems: 'center',
    gap: '6px',
    minWidth: '96px',
    height: '44px',
    padding: '6px 8px',
    boxSizing: 'border-box',
    fontSize: vars.type.ui.size.sm,
    color: vars.color.text.primary,
    border: `1px solid ${vars.color.border.normal}`,
    borderRadius: vars.radius.md,
    selectors: {
      ...focusVisible,
      '&:disabled': { cursor: 'not-allowed', opacity: 0.6 },
    },
  },
]);

export const presetWarn = style({ color: vars.color.state.warn });

export const presetAdd = style([presetPad, { minWidth: '44px', justifyContent: 'center', alignItems: 'center' }]);

// ------------------------------------------------------------------ diagnostics

/**
 * A side column next to the canvas with a fixed width: long engine messages wrap inside it and
 * never squeeze the canvas (collapsed: just the header).
 */
export const gutter = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
  minHeight: 0,
  flex: '0 0 auto',
  // One width open or collapsed: a diagnostic that opens the gutter by itself (an unwired node's
  // E0103) must not narrow the canvas under the user, which re-revealed the new node and shifted
  // the cards mid-gesture (C1 verification: the graph view re-centring).
  width: 'clamp(200px, 28%, 300px)',
});

export const gutterHeader = style({ display: 'flex', alignItems: 'center', gap: '8px' });

export const gutterList = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
  overflowY: 'auto',
  minHeight: 0,
});

export const gutterItem = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateColumns: 'auto minmax(0, 1fr)',
    gap: '4px 8px',
    padding: '6px 8px',
    fontSize: vars.type.ui.size.sm,
    overflowWrap: 'anywhere',
  },
]);

export const gutterTarget = style({
  ...plainButton,
  textAlign: 'left',
  color: vars.color.text.primary,
  minWidth: 0,
  selectors: focusVisible,
});

export const gutterCode = style({ ...mono, color: vars.color.text.muted, marginRight: '6px' });

export const gutterFixes = style({ gridColumn: '2', display: 'flex', flexWrap: 'wrap', gap: '4px' });

export const severityGlyph = styleVariants({
  Error: { color: vars.color.state.error, fontWeight: vars.type.ui.weight.strong },
  Warning: { color: vars.color.state.warn, fontWeight: vars.type.ui.weight.strong },
  Info: { color: vars.color.state.info, fontWeight: vars.type.ui.weight.strong },
});

const diagBadgeBase = style({
  ...plainButton,
  display: 'inline-flex',
  alignItems: 'center',
  gap: '2px',
  height: '18px',
  padding: '0 5px',
  borderRadius: vars.radius.pill,
  ...mono,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.onAccent,
  selectors: focusVisible,
});

export const diagBadge = styleVariants({
  error: [diagBadgeBase, { backgroundColor: vars.color.state.error }],
  warn: [diagBadgeBase, { backgroundColor: vars.color.state.warn }],
  fault: [diagBadgeBase, { backgroundColor: vars.color.state.recording }],
  info: [diagBadgeBase, { backgroundColor: vars.color.state.info }],
});

export const diagTooltip = style({ display: 'flex', flexDirection: 'column', gap: '2px', maxWidth: '320px' });

// ------------------------------------------------------------------ edge inspector

export const edgePanel = style({ display: 'grid', gap: '8px', padding: '12px', minWidth: '260px' });

export const edgeEnds = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr) auto minmax(0, 1fr)',
  gap: '6px',
  alignItems: 'center',
});

export const edgeEnd = style({ display: 'flex', flexDirection: 'column', minWidth: 0, fontSize: vars.type.ui.size.sm });

export const chainList = style({ listStyle: 'none', margin: 0, padding: 0, display: 'grid', gap: '4px' });

export const chainItem = style({
  display: 'grid',
  gridTemplateColumns: '24px minmax(0, 1fr)',
  gap: '6px',
  fontSize: vars.type.ui.size.sm,
});

export const actions = style({ display: 'flex', justifyContent: 'flex-end', gap: '6px', flexWrap: 'wrap' });

// ------------------------------------------------------------------ thumbnails

export const thumb = style({
  position: 'relative',
  display: 'block',
  overflow: 'hidden',
  borderRadius: vars.radius.sm,
});

export const thumbCanvas = style({ display: 'block', width: '100%', height: '100%' });

export const thumbPaused = style({
  position: 'absolute',
  right: '4px',
  bottom: '4px',
  ...mono,
  color: vars.color.text.secondary,
  pointerEvents: 'none',
});

export const thumbBusy = style({
  position: 'absolute',
  left: '4px',
  top: '4px',
  padding: '0 5px',
  borderRadius: vars.radius.pill,
  ...mono,
  color: vars.color.state.warn,
  border: `1px solid ${vars.color.state.warn}`,
  backgroundColor: vars.color.glass.fillStrong,
  pointerEvents: 'none',
});

/** "preview stalled: <cause>" (01-10): the engine reports the node's tap sends nothing. */
export const thumbStalled = style({
  position: 'absolute',
  left: '4px',
  bottom: '4px',
  maxWidth: 'calc(100% - 8px)',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  padding: '0 5px',
  borderRadius: vars.radius.pill,
  ...mono,
  color: vars.color.state.warn,
  border: `1px solid ${vars.color.state.warn}`,
  backgroundColor: vars.color.glass.fillStrong,
  pointerEvents: 'none',
});

const breathe = keyframes({ '0%, 100%': { opacity: 0.35 }, '50%': { opacity: 0.6 } });

export const thumbEmpty = style({
  position: 'absolute',
  inset: 0,
  backgroundImage: vars.texture.wellFill,
  animationName: breathe,
  animationDuration: '2.4s',
  animationIterationCount: 'infinite',
  '@media': { '(prefers-reduced-motion: reduce)': { animation: 'none' } },
});

globalStyle(`${thumb} canvas`, { imageRendering: 'auto' });

/** Flexible gap in a row of actions. */
export const spacer = style({ flex: '1 1 auto' });
