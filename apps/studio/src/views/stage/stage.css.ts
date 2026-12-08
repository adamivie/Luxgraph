/**
 * Stage mode styles (07 §9): black-glass docks around a full-bleed viewport,
 * floating glass toolbars over it, dense inspector rows.
 *
 * Owner: stage agent.
 */

import { globalStyle, style } from '@vanilla-extract/css';

import { focusRing, raisedCard, selectChevron, vars, visuallyHidden, well } from '@/design';

export const root = style({
  display: 'grid',
  gridTemplateRows: 'auto minmax(0, 1fr)',
  gridTemplateColumns: 'minmax(220px, 260px) minmax(0, 1fr)',
  gap: '10px',
  height: '100%',
  minHeight: 0,
  padding: '10px 12px',
  boxSizing: 'border-box',
});

export const header = style({
  gridColumn: '1 / -1',
  display: 'flex',
  // A narrow viewport column (both docks open at 1440 px) wraps the tool groups onto a second
  // row instead of squeezing the model picker to nothing and clipping the last groups.
  flexWrap: 'wrap',
  alignItems: 'center',
  gap: '12px',
  rowGap: '6px',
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

export const side = style({ display: 'flex', flexDirection: 'column', minHeight: 0, gap: '10px' });

export const sideScroll = style({ overflowY: 'auto', minHeight: 0, flex: '1 1 auto' });

/**
 * The Stage lists dock (props, canvases, selection query): when the open selection query and a
 * long canvas list need more height than the dock has, the dock scrolls rather than squeezing
 * the props tree to nothing.
 */
export const listsPanel = style([side, { overflowY: 'auto' }]);

/** The props section of the lists dock: the tree keeps at least a few rows and scrolls inside. */
export const propsSection = style([side, { flex: '1 1 260px', minHeight: '240px' }]);

// Only the tree scrolls; the head, the filter and the tag chips keep their height.
globalStyle(`${listsPanel} > *:not(${propsSection}), ${propsSection} > *:not(${sideScroll})`, { flexShrink: 0 });

export const stageArea = style({
  position: 'relative',
  minHeight: 0,
  minWidth: 0,
  display: 'grid',
  gap: '8px',
  gridTemplateColumns: '1fr',
  gridTemplateRows: '1fr',
  selectors: { '&[data-split="true"]': { gridTemplateColumns: '1fr 1fr', gridTemplateRows: '1fr 1fr' } },
});

export const viewport = style([
  well,
  {
    position: 'relative',
    minHeight: 0,
    minWidth: 0,
    overflow: 'hidden',
    borderRadius: vars.radius.lg,
    outline: 'none',
    selectors: { '&:focus-visible': focusRing },
  },
]);

export const canvas = style({
  position: 'absolute',
  inset: 0,
  width: '100%',
  height: '100%',
  display: 'block',
  touchAction: 'none',
});

export const overlay = style({ position: 'absolute', inset: 0, pointerEvents: 'none' });

export const overlayTopLeft = style({
  position: 'absolute',
  top: '10px',
  left: '10px',
  display: 'flex',
  gap: '6px',
  alignItems: 'center',
  pointerEvents: 'auto',
});

export const overlayTopRight = style([overlayTopLeft, { left: 'auto', right: '10px' }]);
export const overlayBottomLeft = style([overlayTopLeft, { top: 'auto', bottom: '10px' }]);
export const overlayBottomRight = style([overlayTopLeft, { top: 'auto', left: 'auto', bottom: '10px', right: '10px' }]);

export const chip = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  height: '24px',
  padding: '0 10px',
  borderRadius: vars.radius.pill,
  background: vars.color.glass.fillSunken,
  border: `1px solid ${vars.color.border.faint}`,
  color: vars.color.text.secondary,
  fontSize: vars.type.ui.size.xs,
  fontVariantNumeric: 'tabular-nums',
  whiteSpace: 'nowrap',
});

export const marquee = style({
  position: 'absolute',
  border: `1px solid ${vars.color.accent.ui}`,
  background: vars.color.glass.fillSunken,
  pointerEvents: 'none',
});

export const gizmo = style({
  position: 'absolute',
  inset: 0,
  width: '100%',
  height: '100%',
  overflow: 'visible',
  pointerEvents: 'none',
});

/** Wiring visualizer path (07 §9.5): an accent line over the bulbs, on a dark halo for contrast. */
export const wirePath = style({
  fill: 'none',
  stroke: vars.color.accent.ui,
  strokeWidth: 1.5,
  strokeLinejoin: 'round',
  strokeLinecap: 'round',
});

export const wireHalo = style([wirePath, { stroke: vars.color.base[0], strokeWidth: 4, strokeOpacity: 0.7 }]);

export const wireArrow = style({ fill: vars.color.accent.ui });

export const wireMarker = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  paintOrder: 'stroke',
  stroke: vars.color.base[0],
  strokeWidth: 3,
});

/** Prop-name labels in the 3D view (07 §10.6, toggled with N). */
export const propLabel = style({
  fontFamily: vars.type.ui.family,
  fontSize: vars.type.ui.size.xs,
  fill: vars.color.text.primary,
  paintOrder: 'stroke',
  stroke: vars.color.base[0],
  strokeWidth: 3,
  strokeLinejoin: 'round',
});

export const gizmoHandle = style({
  pointerEvents: 'auto',
  cursor: 'grab',
  selectors: { '&:active': { cursor: 'grabbing' } },
});

export const hint = style({
  position: 'absolute',
  left: '50%',
  bottom: '14px',
  transform: 'translateX(-50%)',
  pointerEvents: 'none',
});

export const empty = style({
  position: 'absolute',
  inset: 0,
  display: 'grid',
  placeItems: 'center',
  textAlign: 'center',
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.sm,
  padding: '24px',
});

// ------------------------------------------------------------------ toolbar

export const toolbar = style({
  display: 'flex',
  flex: '0 0 auto',
  alignItems: 'center',
  gap: '2px',
  padding: '3px',
  borderRadius: vars.radius.md,
  background: vars.color.glass.fillSunken,
  border: `1px solid ${vars.color.border.faint}`,
});

export const toolButton = style({
  display: 'inline-grid',
  placeItems: 'center',
  minWidth: '28px',
  height: '26px',
  padding: '0 6px',
  border: 'none',
  borderRadius: vars.radius.sm,
  background: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  cursor: 'pointer',
  selectors: {
    '&:hover': { color: vars.color.text.primary, background: vars.color.glass.fillRaised },
    '&[aria-pressed="true"]': { color: vars.color.text.onAccent, background: vars.color.accent.ui },
    '&:focus-visible': focusRing,
    '&:disabled': { opacity: 0.4, cursor: 'default' },
  },
});

export const toolbarSep = style({
  width: '1px',
  alignSelf: 'stretch',
  margin: '3px 4px',
  background: vars.color.border.normal,
});

// ------------------------------------------------------------------ tree

export const tree = style({ listStyle: 'none', margin: 0, padding: 0 });

export const treeGroup = style({ listStyle: 'none', margin: 0, paddingLeft: '14px' });

export const sectionHead = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  margin: '10px 0 4px',
  padding: '0 4px',
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.04em',
  textTransform: 'uppercase',
  color: vars.color.text.muted,
});

export const row = style({
  display: 'grid',
  gridTemplateColumns: '18px minmax(0, 1fr) auto',
  alignItems: 'center',
  gap: '6px',
  width: '100%',
  minHeight: '26px',
  padding: '0 6px',
  boxSizing: 'border-box',
  border: '1px solid transparent',
  borderRadius: vars.radius.sm,
  background: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  textAlign: 'left',
  cursor: 'pointer',
  selectors: {
    '&:hover': { background: vars.color.glass.fillRaised, color: vars.color.text.primary },
    '&[aria-selected="true"]': {
      background: vars.color.glass.fillRaised,
      borderColor: vars.color.accent.ui,
      color: vars.color.text.primary,
    },
    '&[data-disabled="true"]': { opacity: 0.55 },
    '&:focus-visible': focusRing,
  },
});

export const rowGlyph = style({ color: vars.color.text.muted, textAlign: 'center' });
export const rowName = style({ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });
export const rowMeta = style({
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.xs,
  fontVariantNumeric: 'tabular-nums',
});

export const filter = style({
  width: '100%',
  height: '28px',
  boxSizing: 'border-box',
  padding: '0 10px',
  borderRadius: vars.radius.sm,
  border: `1px solid ${vars.color.border.normal}`,
  background: vars.color.well.fill,
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  selectors: { '&:focus-visible': focusRing, '&::placeholder': { color: vars.color.text.muted } },
});

// ------------------------------------------------------------------ inspector

export const inspector = style({ display: 'flex', flexDirection: 'column', gap: '10px', minWidth: 0 });

export const inspectorHead = style({ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 });

export const inspectorGlyph = style({
  display: 'inline-grid',
  placeItems: 'center',
  width: '28px',
  height: '28px',
  borderRadius: vars.radius.sm,
  background: vars.color.glass.fillRaised,
  color: vars.color.text.primary,
});

export const section = style([raisedCard, { padding: '10px', display: 'grid', gap: '8px' }]);

export const sectionTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.04em',
  textTransform: 'uppercase',
  color: vars.color.text.muted,
});

export const field = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(84px, 38%) minmax(0, 1fr)',
  alignItems: 'center',
  gap: '8px',
  minWidth: 0,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const fieldControls = style({ display: 'flex', gap: '4px', minWidth: 0, alignItems: 'center' });

export const input = style([
  filter,
  { height: '26px', padding: '0 8px', fontVariantNumeric: 'tabular-nums', minWidth: 0 },
]);

export const textarea = style([input, { height: 'auto', minHeight: '56px', padding: '6px 8px', resize: 'vertical' }]);

export const select = style([input, selectChevron]);

/** The place tool's model picker in the Stage toolbar: never squeezed below its longest label. */
export const placeSelect = style([select, { flex: '0 0 auto', width: 'auto', minWidth: '12ch' }]);

export const checkbox = style({ accentColor: vars.color.accent.ui, width: '16px', height: '16px', margin: 0 });

export const actions = style({ display: 'flex', flexWrap: 'wrap', gap: '6px' });

export const tag = style([
  chip,
  { height: '22px', padding: '0 4px 0 8px', gap: '2px', color: vars.color.text.primary },
]);

export const tagRemove = style({
  border: 'none',
  background: 'transparent',
  color: vars.color.text.muted,
  cursor: 'pointer',
  padding: '0 4px',
  font: 'inherit',
  selectors: { '&:hover': { color: vars.color.text.primary }, '&:focus-visible': focusRing },
});

export const tags = style({ display: 'flex', flexWrap: 'wrap', gap: '4px', alignItems: 'center' });

export const muted = style({ color: vars.color.text.muted, fontSize: vars.type.ui.size.xs });

export const error = style({ color: vars.color.state.error, fontSize: vars.type.ui.size.xs });

export const mono = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  fontFeatureSettings: vars.type.mono.features,
});

export const selectionText = style([input, mono, { height: '30px' }]);

export const list = style({ listStyle: 'none', margin: 0, padding: 0, display: 'grid', gap: '2px' });

export const listItem = style({
  display: 'flex',
  alignItems: 'center',
  gap: '6px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
  minWidth: 0,
});

export const srOnly = visuallyHidden;

// ------------------------------------------------------------------ canvas view / pip

export const canvas2d = style([
  well,
  { position: 'relative', minHeight: 0, minWidth: 0, overflow: 'hidden', borderRadius: vars.radius.lg },
]);

export const pip = style({
  position: 'absolute',
  right: '10px',
  bottom: '44px',
  width: '280px',
  height: '150px',
  pointerEvents: 'auto',
});

/** The preview's top bar: status on the left, actions on the right, never overlapping. */
export const pipBar = style({
  position: 'absolute',
  top: '8px',
  left: '8px',
  right: '8px',
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: '6px',
  minWidth: 0,
  pointerEvents: 'auto',
});

/** The preview in a column its mode reserves (Perform): in flow, the same size as the floating one. */
export const pipColumn = style({
  position: 'relative',
  flex: '0 0 auto',
  width: '280px',
  height: '150px',
});

// Collapsed, the bar is the whole preview: it lays out in flow so the section keeps its height.
globalStyle(`${pip}[data-collapsed] > ${pipBar}, ${pipColumn}[data-collapsed] > ${pipBar}`, {
  position: 'static',
  padding: '8px',
});

export const pipActions = style({ display: 'flex', gap: '6px', flexShrink: 0 });

export const pipCanvas = style({ width: '100%', height: '100%', display: 'block', borderRadius: vars.radius.md });

export const legend = style({ display: 'flex', alignItems: 'center', gap: '8px' });

export const swatch = style({ width: '10px', height: '10px', borderRadius: vars.radius.pill });

globalStyle(`${section} > ${sectionTitle} + *`, { marginTop: 0 });

/* `/__perf/stage` harness. */
export const perfRoot = style({
  position: 'fixed',
  inset: 0,
  display: 'grid',
  gridTemplateRows: '1fr auto',
  background: vars.color.base[0],
});

export const perfViewport = style({ position: 'relative', minHeight: 0, overflow: 'hidden' });

export const perfReadout = style({
  padding: '6px 12px',
  fontFamily: vars.type.mono.family,
  fontSize: '12px',
  color: vars.color.text.secondary,
});

/* Vec3 rows: label above, three equal fields that shrink with the inspector. */
export const fieldStacked = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr)',
  gap: '4px',
  minWidth: 0,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const vec3 = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(3, minmax(0, 1fr))',
  gap: '4px',
  minWidth: 0,
});

export const axisField = style({ selectors: { '&&': { minWidth: 0 } } });

/** "Auto" on the wiring toggle when the overlay is up because of the selection (W10). */
export const autoTag = style({
  marginLeft: '4px',
  padding: '0 4px',
  borderRadius: vars.radius.xs,
  fontSize: vars.type.ui.size.xs,
  lineHeight: '14px',
  color: vars.color.accent.ui,
  border: `1px solid ${vars.color.accent.ui}`,
});

/**
 * Layer for the floating preview: the bottom right corner of the main area, above the mode's
 * content, below the safety layer. Absolute, not fixed: the main panel's glass `backdrop-filter`
 * made it the containing block of a fixed layer only with full effects; in low-FX (no
 * backdrop-filter) a fixed layer escaped to the window corner, under the right panel (VD-6).
 */
export const pipLayer = style({
  position: 'absolute',
  right: 0,
  bottom: 0,
  width: 0,
  height: 0,
  zIndex: vars.z.floating,
  pointerEvents: 'none',
});

/** The column a mode reserves for the docked preview: the preview sits at its bottom. */
export const pipDock = style({
  display: 'flex',
  flexDirection: 'column',
  justifyContent: 'flex-end',
  minHeight: 0,
});

/** A plain field label inside an inspector section (the canvas "Query", W12). */
export const fieldLabel = style({ fontSize: vars.type.ui.size.sm, color: vars.color.text.secondary });

/** Buffer preview (B5, W10): dot grid on a well, size readout below. */
export const bufferMap = style({ display: 'flex', flexDirection: 'column', gap: '4px', alignItems: 'flex-start' });

export const bufferCanvas = style([well, { width: '240px', height: '120px', display: 'block' }]);

/** Another client's initial over the prop it has selected (07 §6.3 presence). */
export const presenceInitial = style({
  fontFamily: vars.type.ui.family,
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.strong,
  paintOrder: 'stroke',
  stroke: vars.color.base[0],
  strokeWidth: 3,
  strokeLinejoin: 'round',
});
