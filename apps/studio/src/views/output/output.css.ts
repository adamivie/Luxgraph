/**
 * Output mode styles (07 §11–§12, 09 §C): black-glass devices dock, port
 * strips with proportional run segments, the universe map, guardrail cards,
 * the readout bar, inspector rows, the colour-order wizard and the printable
 * installer sheet. Colours and shadows only from tokens and recipes.
 *
 * Owner: patch agent.
 */

import { globalStyle, style, styleVariants } from '@vanilla-extract/css';

import { focusRing, glassPanel, raisedCard, selectChevron, vars, visuallyHidden, well } from '@/design';

/** Content swatch `i` (0…23) as a CSS variable (local: `.css.ts` files export styles only). */
function swatchColor(i: number): string {
  return vars.color.content[String(((i % 24) + 24) % 24) as `${number}`] ?? vars.color.accent.ui;
}

const mono = {
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.md,
} as const;

// ------------------------------------------------------------------ layout

export const root = style({
  display: 'grid',
  // Toolbar, devices (capped so the patch keeps the room), patch, readout bar.
  gridTemplateRows: 'auto minmax(96px, max-content) minmax(0, 1fr) auto',
  gridTemplateColumns: 'minmax(0, 1fr)',
  gap: '10px',
  height: '100%',
  minHeight: 0,
  padding: '10px 12px',
  boxSizing: 'border-box',
});

export const header = style({
  gridColumn: '1 / -1',
  display: 'flex',
  alignItems: 'center',
  flexWrap: 'wrap',
  gap: '10px',
  minWidth: 0,
});

export const title = style({
  margin: 0,
  fontSize: vars.type.ui.size.lg,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const subtitle = style({
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.muted,
  fontVariantNumeric: 'tabular-nums',
  whiteSpace: 'nowrap',
});

export const spacer = style({ flex: '1 1 auto' });

export const toolGroup = style({ display: 'flex', alignItems: 'center', gap: '6px' });

export const panel = style([
  glassPanel,
  {
    display: 'flex',
    flexDirection: 'column',
    minHeight: 0,
    minWidth: 0,
    borderRadius: vars.radius.lg,
    overflow: 'hidden',
  },
]);

export const panelHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  padding: '8px 12px',
  borderBottom: `1px solid ${vars.color.border.faint}`,
  minHeight: '36px',
  flexWrap: 'wrap',
});

export const panelTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.md,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const scroll = style({ overflow: 'auto', minHeight: 0, flex: '1 1 auto' });

export const body = style({ padding: '10px 12px', display: 'flex', flexDirection: 'column', gap: '10px' });

export const muted = style({ color: vars.color.text.muted, fontSize: vars.type.ui.size.sm });

export const hint = style({ color: vars.color.text.secondary, fontSize: vars.type.ui.size.sm, margin: 0 });

export const monoText = style(mono);

export const srOnly = visuallyHidden;

/** Visible label of a pinned start field ("Universe", "Channel"; W12). */
export const pinLabel = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted, whiteSpace: 'nowrap' });

// ------------------------------------------------------------------ devices table

export const table = style({ width: '100%', borderCollapse: 'collapse', fontSize: vars.type.ui.size.sm });

export const th = style({
  textAlign: 'left',
  fontWeight: vars.type.ui.weight.medium,
  color: vars.color.text.muted,
  padding: '6px 8px',
  position: 'sticky',
  top: 0,
  background: vars.color.glass.fillStrong,
  borderBottom: `1px solid ${vars.color.border.faint}`,
  whiteSpace: 'nowrap',
  zIndex: 1,
});

export const tr = style({
  borderBottom: `1px solid ${vars.color.border.faint}`,
  selectors: {
    '&[data-selected="true"]': { background: vars.color.glass.fillRaised },
    '&:hover': { background: vars.color.glass.fillRaised },
  },
});

export const td = style({ padding: '6px 8px', verticalAlign: 'middle', color: vars.color.text.secondary });

export const rowButton = style({
  all: 'unset',
  cursor: 'pointer',
  display: 'block',
  maxWidth: '160px',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  color: vars.color.text.primary,
  fontWeight: vars.type.ui.weight.medium,
  borderRadius: vars.radius.sm,
  selectors: { '&:focus-visible': focusRing },
});

export const monoCell = style({ ...mono, color: vars.color.text.secondary, whiteSpace: 'nowrap' });

export const reasons = style({ display: 'block', color: vars.color.text.muted, fontSize: vars.type.ui.size.xs });

// ------------------------------------------------------------------ controller header

export const ctlHeader = style({ display: 'flex', alignItems: 'center', gap: '10px', flexWrap: 'wrap' });

export const check = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
  cursor: 'pointer',
  selectors: { '&[aria-disabled="true"]': { cursor: 'default', opacity: 0.55 } },
});

globalStyle(`${check} input`, { accentColor: vars.color.accent.ui, margin: 0 });

// ------------------------------------------------------------------ port strips

export const strips = style({ display: 'flex', flexDirection: 'column', gap: '10px' });

export const strip = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateColumns: '84px minmax(0, 1fr) auto',
    alignItems: 'center',
    gap: '10px',
    padding: '8px 10px',
    borderRadius: vars.radius.md,
    selectors: {
      '&[data-selected="true"]': { outline: `1px solid ${vars.color.accent.ui}` },
      '&[data-drop="true"]': { outline: `2px dashed ${vars.color.accent.focus}` },
    },
  },
]);

export const stripLabel = style({
  all: 'unset',
  cursor: 'pointer',
  display: 'flex',
  flexDirection: 'column',
  gap: '2px',
  color: vars.color.text.primary,
  fontWeight: vars.type.ui.weight.medium,
  fontSize: vars.type.ui.size.sm,
  borderRadius: vars.radius.sm,
  selectors: { '&:focus-visible': focusRing },
});

export const stripTrack = style([
  well,
  {
    position: 'relative',
    display: 'flex',
    height: '30px',
    borderRadius: vars.radius.sm,
    overflow: 'hidden',
    minWidth: 0,
  },
]);

// Drag sources are spans with explicit resets: `all: unset` stops Chromium from starting an HTML5 drag.
export const segment = style({
  margin: 0,
  border: 'none',
  outline: 'none',
  fontFamily: 'inherit',
  boxSizing: 'border-box',
  position: 'relative',
  height: '100%',
  minWidth: '6px',
  display: 'flex',
  alignItems: 'center',
  padding: '0 6px',
  overflow: 'hidden',
  whiteSpace: 'nowrap',
  textOverflow: 'ellipsis',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.onAccent,
  fontWeight: vars.type.ui.weight.medium,
  borderRight: `1px solid ${vars.color.base[0]}`,
  cursor: 'grab',
  selectors: {
    '&:focus-visible': { ...focusRing, zIndex: 2 },
    '&[data-selected="true"]': { outline: `2px solid ${vars.color.text.primary}`, outlineOffset: '-2px' },
    '&[data-pending="true"]': { opacity: 0.55 },
  },
});

export const segmentStatus = styleVariants({
  ok: {},
  duplicate: { backgroundImage: `repeating-linear-gradient(90deg, transparent 0 6px, ${vars.color.base[0]} 6px 7px)` },
  overlaps: { outline: `2px solid ${vars.color.state.error}`, outlineOffset: '-2px' },
  truncated: { outline: `2px solid ${vars.color.state.warn}`, outlineOffset: '-2px' },
  disabled: { opacity: 0.4 },
});

export const gapSegment = style({
  color: vars.color.text.secondary,
  backgroundColor: vars.color.glass.fillSunken,
  backgroundImage: `repeating-linear-gradient(135deg, ${vars.color.border.normal} 0 3px, transparent 3px 7px)`,
});

export const nullSegment = style({
  height: '100%',
  minWidth: '4px',
  background: vars.color.led.off,
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.xs,
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'center',
  borderRight: `1px solid ${vars.color.base[0]}`,
});

export const overflowSegment = style({
  position: 'absolute',
  top: 0,
  bottom: 0,
  right: 0,
  minWidth: '6px',
  backgroundImage: `repeating-linear-gradient(135deg, ${vars.color.state.error} 0 5px, transparent 5px 9px)`,
  borderLeft: `2px solid ${vars.color.state.error}`,
  color: vars.color.text.primary,
  pointerEvents: 'none',
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  display: 'flex',
  alignItems: 'center',
  padding: '0 6px',
});

export const capacityMark = style({
  position: 'absolute',
  top: 0,
  bottom: 0,
  width: '2px',
  background: vars.color.state.warn,
  pointerEvents: 'none',
});

export const stripMeta = style({
  ...mono,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.muted,
  textAlign: 'right',
  whiteSpace: 'nowrap',
  display: 'flex',
  flexDirection: 'column',
  gap: '2px',
});

export const unpatched = style({
  display: 'flex',
  flexWrap: 'wrap',
  gap: '6px',
  listStyle: 'none',
  margin: 0,
  padding: 0,
});

/** The devices panel never takes more than a third of the mode. */
export const devicesPanel = style({ maxHeight: '34vh' });

export const chipButton = style([
  raisedCard,
  {
    margin: 0,
    outline: 'none',
    fontFamily: 'inherit',
    boxSizing: 'border-box',
    display: 'inline-flex',
    alignItems: 'center',
    gap: '6px',
    padding: '4px 8px',
    borderRadius: vars.radius.pill,
    fontSize: vars.type.ui.size.xs,
    color: vars.color.text.primary,
    cursor: 'grab',
    border: `1px solid ${vars.color.border.normal}`,
    selectors: { '&:focus-visible': focusRing },
  },
]);

export const swatchDot = style({ width: '8px', height: '8px', borderRadius: vars.radius.pill, flex: 'none' });

// ------------------------------------------------------------------ universe map

export const uniRow = style({
  display: 'grid',
  gridTemplateColumns: '64px minmax(0, 1fr) 72px',
  alignItems: 'center',
  gap: '8px',
  height: '24px',
});

export const uniLabel = style({ ...mono, color: vars.color.text.secondary });

export const uniTrack = style([
  well,
  { position: 'relative', height: '16px', borderRadius: vars.radius.sm, overflow: 'hidden' },
]);

export const uniSpan = style({
  all: 'unset',
  position: 'absolute',
  top: 0,
  bottom: 0,
  cursor: 'pointer',
  minWidth: '2px',
  selectors: {
    '&:focus-visible': { ...focusRing, zIndex: 2 },
    '&[data-conflict="true"]': {
      backgroundImage: `repeating-linear-gradient(135deg, ${vars.color.state.error} 0 4px, transparent 4px 8px)`,
      outline: `1px solid ${vars.color.state.error}`,
      outlineOffset: '-1px',
      zIndex: 1,
    },
  },
});

export const uniUse = style({
  ...mono,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.muted,
  textAlign: 'right',
});

export const uniScale = style({
  display: 'grid',
  gridTemplateColumns: '64px minmax(0, 1fr) 72px',
  gap: '8px',
  ...mono,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.muted,
});

export const uniScaleTicks = style({ display: 'flex', justifyContent: 'space-between' });

// ------------------------------------------------------------------ guardrails

export const cards = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '8px',
  listStyle: 'none',
  margin: 0,
  padding: 0,
});

export const card = style([
  raisedCard,
  { padding: '10px 12px', borderRadius: vars.radius.md, display: 'flex', flexDirection: 'column', gap: '8px' },
]);

export const cardHead = style({ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' });

/** Where a guardrail points ("Roofline sACN · Port 1 · Run 1"), beside its severity chip. */
export const cardTarget = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.secondary });

export const cardMessage = style({ margin: 0, color: vars.color.text.primary, fontSize: vars.type.ui.size.sm });

export const fixRow = style({ display: 'flex', gap: '6px', flexWrap: 'wrap', alignItems: 'center' });

/** A guardrail's fixes: spaced wide enough that one fix's commands never read as the next's. */
export const fixList = style({ display: 'flex', gap: '10px 24px', flexWrap: 'wrap', alignItems: 'flex-start' });

/** One fix: its button over the commands it runs, so captions never run into the next fix. */
export const fixItem = style({ display: 'flex', flexDirection: 'column', alignItems: 'flex-start', gap: '4px' });

export const preview = style({
  ...mono,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.muted,
  margin: 0,
  paddingLeft: '16px',
});

// ------------------------------------------------------------------ readout / find

export const readoutBar = style([
  glassPanel,
  {
    gridColumn: '1 / -1',
    display: 'flex',
    alignItems: 'center',
    gap: '10px',
    padding: '6px 12px',
    borderRadius: vars.radius.md,
    minHeight: '32px',
    minWidth: 0,
  },
]);

export const readout = style({
  ...mono,
  color: vars.color.text.primary,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  minWidth: 0,
});

export const findForm = style({ display: 'flex', alignItems: 'center', gap: '6px' });

export const input = style({
  ...mono,
  boxSizing: 'border-box',
  height: '28px',
  padding: '0 8px',
  borderRadius: vars.radius.sm,
  border: `1px solid ${vars.color.border.normal}`,
  background: vars.color.well.fill,
  color: vars.color.text.primary,
  minWidth: 0,
  selectors: {
    '&:focus-visible': focusRing,
    '&[aria-invalid="true"]': { borderColor: vars.color.state.error },
    '&:disabled': { opacity: 0.55 },
  },
});

export const findInput = style([input, { width: '150px' }]);

export const select = style([
  input,
  {
    fontFamily: vars.type.ui.family,
    fontSize: vars.type.ui.size.sm,
    flex: '1 1 96px',
    maxWidth: '100%',
    ...selectChevron,
  },
]);

export const error = style({ color: vars.color.state.error, fontSize: vars.type.ui.size.sm });

// ------------------------------------------------------------------ inspector rows

export const section = style({ display: 'flex', flexDirection: 'column', gap: '6px', padding: '8px 0' });

export const sectionTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.muted,
  textTransform: 'uppercase',
  letterSpacing: '0.06em',
});

export const field = style({
  display: 'grid',
  gridTemplateColumns: '96px minmax(0, 1fr)',
  alignItems: 'center',
  gap: '8px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const fieldControls = style({
  display: 'flex',
  alignItems: 'center',
  flexWrap: 'wrap',
  gap: '6px',
  minWidth: 0,
});

/** The controls row of a run in the port inspector (below its name). */
export const runControls = style([fieldControls, { gridColumn: '1 / -1', justifyContent: 'flex-end' }]);

export const runList = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
});

export const runItem = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateColumns: 'auto minmax(0, 1fr)',
    alignItems: 'center',
    gap: '6px',
    padding: '6px 8px',
    borderRadius: vars.radius.sm,
    fontSize: vars.type.ui.size.sm,
    selectors: { '&[data-selected="true"]': { outline: `1px solid ${vars.color.accent.ui}` } },
  },
]);

export const runName = style({
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  color: vars.color.text.primary,
});

export const runAddr = style({ ...mono, fontSize: vars.type.mono.size.sm, color: vars.color.text.muted });

// ------------------------------------------------------------------ wizard

export const wizardSteps = style({ display: 'flex', gap: '6px', margin: 0, padding: 0, listStyle: 'none' });

export const wizardStep = style({
  ...mono,
  padding: '2px 8px',
  borderRadius: vars.radius.pill,
  border: `1px solid ${vars.color.border.normal}`,
  color: vars.color.text.muted,
  selectors: {
    '&[data-state="current"]': { color: vars.color.text.primary, borderColor: vars.color.accent.ui },
    '&[data-state="done"]': { color: vars.color.text.secondary },
  },
});

export const answerGrid = style({ display: 'grid', gridTemplateColumns: 'repeat(5, minmax(0, 1fr))', gap: '8px' });

export const answerSwatch = style({
  display: 'inline-block',
  width: '14px',
  height: '14px',
  borderRadius: vars.radius.pill,
  border: `1px solid ${vars.color.border.hi}`,
});

export const answerColor = styleVariants({
  red: { background: swatchColor(0) },
  green: { background: swatchColor(7) },
  blue: { background: swatchColor(12) },
  white: { background: vars.color.text.primary },
  nothing: { background: vars.color.led.off },
});

export const bigOrder = style({
  ...mono,
  fontSize: vars.type.show.size.lg,
  color: vars.color.text.primary,
  letterSpacing: '0.2em',
});

// ------------------------------------------------------------------ test menu / chips

export const menu = style({ display: 'flex', flexDirection: 'column', gap: '8px', padding: '10px', minWidth: '260px' });

export const menuGrid = style({ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '6px' });

export const levelRow = style({ display: 'flex', alignItems: 'center', gap: '8px', fontSize: vars.type.ui.size.sm });

export const range = style({ flex: '1 1 auto', accentColor: vars.color.accent.ui });

export const testsList = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
});

// ------------------------------------------------------------------ wiring picture

export const wiring = style([well, { display: 'block', borderRadius: vars.radius.md, width: '100%' }]);

export const wiringSmall = style({ maxWidth: '220px' });

// ------------------------------------------------------------------ installer sheet

export const sheetTable = style({
  width: '100%',
  borderCollapse: 'collapse',
  fontSize: vars.type.ui.size.sm,
  fontVariantNumeric: 'tabular-nums',
});

export const sheetTitle = style({ margin: 0, fontSize: vars.type.ui.size.md, color: vars.color.text.primary });

/** While printing the installer sheet only the sheet is shown, black on white for paper. */
export const printSheet = style({});

/* Paper: the page itself turns white so dark ink reads on it. */
globalStyle(`html:has(body[data-lux-print="installer"]), body[data-lux-print="installer"]`, {
  '@media': { print: { background: vars.color.lift, backgroundImage: 'none' } },
});

globalStyle(`body[data-lux-print="installer"] *`, {
  '@media': { print: { visibility: 'hidden' } },
});

globalStyle(`body[data-lux-print="installer"] ${printSheet}, body[data-lux-print="installer"] ${printSheet} *`, {
  '@media': {
    print: {
      visibility: 'visible',
      color: vars.color.base[0],
      background: 'transparent',
      boxShadow: 'none',
      backdropFilter: 'none',
      borderColor: vars.color.base[0],
    },
  },
});

/* Ancestors of the sheet stop clipping and stop being containing blocks, so the
   sheet lays out from the top of the page and flows across as many pages as it needs. */
globalStyle(`body[data-lux-print="installer"] *:has(${printSheet})`, {
  '@media': {
    print: {
      position: 'static',
      overflow: 'visible',
      height: 'auto',
      maxHeight: 'none',
      transform: 'none',
      contain: 'none',
      backdropFilter: 'none',
    },
  },
});

globalStyle(`body[data-lux-print="installer"] ${printSheet}`, {
  '@media': { print: { position: 'absolute', top: 0, left: 0, right: 0, padding: '12mm', overflow: 'visible' } },
});

globalStyle(`body[data-lux-print="installer"] ${printSheet} th, body[data-lux-print="installer"] ${printSheet} td`, {
  '@media': { print: { border: `1px solid ${vars.color.base[0]}`, padding: '2mm' } },
});

globalStyle(`body[data-lux-print="installer"] ${printSheet} [data-print="hide"]`, {
  '@media': { print: { display: 'none' } },
});

// ------------------------------------------------------------------ power panel (07 §11.6)

/** Estimated load against the PSU's rating: the track is the rating, the derate line the usable current. */
export const powerBar = style([
  well,
  {
    position: 'relative',
    height: '10px',
    minWidth: '160px',
    borderRadius: vars.radius.pill,
    overflow: 'hidden',
  },
]);

export const powerFill = styleVariants({
  ok: { position: 'absolute', inset: '0 auto 0 0', background: vars.color.state.ok },
  warn: { position: 'absolute', inset: '0 auto 0 0', background: vars.color.state.warn },
  idle: { position: 'absolute', inset: '0 auto 0 0', background: vars.color.text.muted },
});

export const powerDerate = style({
  position: 'absolute',
  top: 0,
  bottom: 0,
  width: '2px',
  background: vars.color.text.primary,
  opacity: 0.8,
});
