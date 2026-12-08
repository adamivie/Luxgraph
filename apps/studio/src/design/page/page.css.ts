import { globalStyle, style, styleVariants } from '@vanilla-extract/css';

import { raisedCard, well } from '../recipes.css';
import { vars } from '../tokens.css';

/** Synthetic bloom backdrop behind the page (prototype `Main` board): content colours as soft light. */
/** Content colour variable `i` (the theme types the 24 colours as a numeric-key record). */
const contentVar = (i: number): string => vars.color.content[String(i) as `${number}`] ?? vars.color.accent.ui;
const bloom = (color: string, alpha: number): string => `rgb(from ${color} r g b / ${String(alpha)})`;

export const page = style({
  position: 'relative',
  minHeight: '100%',
  overflow: 'hidden',
  backgroundColor: vars.color.base[0],
  color: vars.color.text.primary,
});

export const backdrop = style({
  position: 'absolute',
  inset: 0,
  pointerEvents: 'none',
  backgroundImage: [
    `radial-gradient(420px 300px at 18% 12%, ${bloom(contentVar(0), 0.3)}, transparent 70%)`,
    `radial-gradient(520px 340px at 80% 8%, ${bloom(contentVar(11), 0.26)}, transparent 70%)`,
    `radial-gradient(460px 320px at 62% 40%, ${bloom(contentVar(14), 0.22)}, transparent 70%)`,
    `radial-gradient(360px 260px at 25% 60%, ${bloom(contentVar(4), 0.16)}, transparent 70%)`,
    `radial-gradient(520px 380px at 85% 75%, ${bloom(contentVar(2), 0.18)}, transparent 70%)`,
  ].join(', '),
});

export const content = style({
  position: 'relative',
  display: 'flex',
  flexDirection: 'column',
  gap: '20px',
  maxWidth: '1328px',
  margin: '0 auto',
  padding: '40px 56px 64px',
});

export const header = style({
  display: 'flex',
  alignItems: 'flex-end',
  justifyContent: 'space-between',
  gap: '24px',
  flexWrap: 'wrap',
});

export const kicker = style({
  margin: 0,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.md,
  letterSpacing: '0.14em',
  textTransform: 'uppercase',
  color: vars.color.text.secondary,
});

export const title = style({
  margin: '6px 0',
  fontSize: '40px',
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '-0.02em',
});

export const lede = style({
  margin: 0,
  maxWidth: '640px',
  fontSize: vars.type.ui.size.lg,
  color: vars.color.text.secondary,
});

export const toolbar = style({
  display: 'flex',
  alignItems: 'center',
  gap: '10px',
  flexWrap: 'wrap',
});

export const grid2 = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
  alignItems: 'start',
  gap: '20px',
});

export const stack = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '14px',
});

export const row = style({
  display: 'flex',
  alignItems: 'center',
  gap: '12px',
  flexWrap: 'wrap',
});

export const rowTop = style([row, { alignItems: 'flex-start' }]);

export const subhead = style({
  margin: 0,
  fontSize: vars.type.ui.size.md,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.secondary,
});

export const note = style({
  margin: 0,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
});

export const divider = style({
  height: '1px',
  border: 0,
  margin: 0,
  backgroundColor: vars.color.border.faint,
});

/** A labelled cell of a state matrix (VD-3). */
export const cell = style({
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'center',
  gap: '8px',
  minWidth: 0,
});

export const cellLabel = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
  whiteSpace: 'nowrap',
});

export const matrix = styleVariants({
  pads: { display: 'grid', gridTemplateColumns: 'repeat(6, minmax(0, 1fr))', gap: '14px', alignItems: 'start' },
  knobs: { display: 'grid', gridTemplateColumns: 'repeat(5, minmax(0, 1fr))', gap: '12px', alignItems: 'start' },
  faders: { display: 'grid', gridTemplateColumns: 'repeat(4, minmax(0, 1fr))', gap: '12px', alignItems: 'start' },
  chips: { display: 'grid', gridTemplateColumns: 'repeat(12, minmax(0, 1fr))', gap: '12px' },
  states: { display: 'grid', gridTemplateColumns: 'repeat(3, minmax(0, 1fr))', gap: '10px' },
});

export const padCell = style([cell, { alignItems: 'stretch' }]);

// --- Colour tokens -----------------------------------------------------------

export const swatchGrid = style({
  listStyle: 'none',
  margin: 0,
  padding: 0,
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fill, minmax(196px, 1fr))',
  gap: '8px',
});

export const swatch = style([
  raisedCard,
  {
    display: 'grid',
    gridTemplateColumns: 'auto 1fr',
    gridTemplateRows: 'auto auto auto',
    columnGap: '10px',
    alignItems: 'center',
    padding: '8px',
  },
]);

export const swatchChip = style({
  gridRow: '1 / span 3',
  width: '28px',
  height: '28px',
  borderRadius: vars.radius.sm,
  border: `1px solid ${vars.color.border.hi}`,
});

export const swatchName = style({
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.primary,
});

export const swatchValue = style({
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  fontFeatureSettings: vars.type.mono.features,
  color: vars.color.text.secondary,
});

export const swatchContrast = style([swatchValue, { fontSize: vars.type.mono.size.xs }]);

export const contrastTable = style({
  width: '100%',
  borderCollapse: 'collapse',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  fontFeatureSettings: vars.type.mono.features,
});

globalStyle(`${contrastTable} th, ${contrastTable} td`, {
  padding: '6px 8px',
  textAlign: 'right',
  borderBottom: `1px solid ${vars.color.border.faint}`,
});
globalStyle(`${contrastTable} th:first-child, ${contrastTable} td:first-child`, { textAlign: 'left' });
globalStyle(`${contrastTable} th`, { color: vars.color.text.secondary, fontWeight: vars.type.ui.weight.medium });

export const typeSample = styleVariants({
  display: { margin: 0, fontSize: vars.type.ui.size.xl, fontWeight: vars.type.ui.weight.strong },
  body: { margin: 0, fontSize: vars.type.ui.size.md, color: vars.color.text.secondary },
  mono: {
    margin: 0,
    fontFamily: vars.type.mono.family,
    fontFeatureSettings: vars.type.mono.features,
    fontSize: vars.type.mono.size.md,
  },
  show: {
    margin: 0,
    fontSize: vars.type.show.size.xl,
    fontWeight: vars.type.ui.weight.strong,
    letterSpacing: '-0.01em',
  },
});

// --- Elevation ladder (VD-2) -------------------------------------------------

export const ladder = style({
  position: 'relative',
  height: '300px',
  borderRadius: vars.radius.pad,
  backgroundColor: vars.color.base[1],
  border: `1px solid ${vars.color.border.faint}`,
  overflow: 'hidden',
});

export const ladderBloom = style({
  position: 'absolute',
  inset: 0,
  backgroundImage: [
    `radial-gradient(160px 120px at 30% 40%, ${bloom(contentVar(2), 0.55)}, transparent 70%)`,
    `radial-gradient(180px 140px at 75% 60%, ${bloom(contentVar(10), 0.45)}, transparent 70%)`,
    // Fine stripes give the backdrop high-frequency energy, so the blur under glass is measurable (VD-2).
    `repeating-linear-gradient(90deg, ${bloom(vars.color.text.primary, 0.1)} 0 2px, transparent 2px 6px)`,
  ].join(', '),
});

export const ladderItem = style({
  position: 'absolute',
  boxSizing: 'border-box',
  padding: '12px',
});

export const ladderTitle = style({ margin: 0, fontSize: vars.type.ui.size.sm, fontWeight: vars.type.ui.weight.strong });
export const ladderMeta = style({
  margin: '4px 0 0',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.secondary,
});

export const wellBox = style([well, { borderRadius: vars.radius.md }]);

// --- Motion demo (VD-8) ------------------------------------------------------

export const motionTrack = style([
  well,
  {
    position: 'relative',
    width: '220px',
    height: '14px',
    borderRadius: vars.radius.pill,
  },
]);

export const motionDot = style({
  position: 'absolute',
  top: '2px',
  left: '2px',
  width: '10px',
  height: '10px',
  borderRadius: '50%',
  backgroundColor: vars.color.accent.ui,
  transitionProperty: 'transform',
  transitionDuration: vars.motion.duration.slow,
  selectors: {
    '[data-played] &': { transform: 'translateX(206px)' },
  },
});

/** Busy-looking but deterministic content for the viewport demo. */
export const viewportFrame = style({
  position: 'relative',
  height: '220px',
  borderRadius: vars.radius.pad,
  overflow: 'hidden',
  backgroundColor: vars.color.well.fill,
});

export const viewportCanvas = style({
  position: 'absolute',
  inset: 0,
  width: '100%',
  height: '100%',
});

export const viewportPanel = style({
  position: 'absolute',
  left: '24px',
  right: '24px',
  top: '60px',
  height: '100px',
  padding: '14px',
});

/** Fixed-height frame for the tree list demo (the tree virtualises inside it). */
export const treeBox = style({ width: '300px', height: '220px', display: 'grid' });
