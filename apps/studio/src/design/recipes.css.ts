import { createGlobalVar, createVar, keyframes, style } from '@vanilla-extract/css';

import { vars } from './tokens.css';

/**
 * Surface recipes built only from tokens (07 §7.2–§7.4): glass (panel /
 * floating / nested), raised cards, wells, the data-driven glow layers and the
 * motion/low-FX selectors. This is the one file where shadows and filters are
 * composed (`luxgraph/no-raw-shadow` is off here); colours still come
 * exclusively from `vars`. Widgets compose these recipes and reference the
 * `vars.shadow.*` tokens; they never write a shadow or filter literal.
 *
 * Page-wide switches on the root element:
 *  - `data-fx="low"` — low-FX (07 §7.6): no backdrop blur, no grain, solid
 *    fills, single-layer shadows and glow; borders, highlights, bevels, glow
 *    colours and press geometry are kept.
 *  - `data-motion="reduced"` — the in-app reduced-motion setting; the same
 *    rules apply under `prefers-reduced-motion: reduce` (07 §7.5).
 */

/** Selector prefix: low-FX mode is on (07 §7.6). */
export const lowFx = '[data-fx="low"] &';
/** Selector prefix: the in-app reduced-motion setting is on (07 §7.5). */
export const reducedMotionSetting = '[data-motion="reduced"] &';
/** Media query: the OS asks for reduced motion (07 §7.5). */
export const reducedMotionQuery = '(prefers-reduced-motion: reduce)';

// ---------------------------------------------------------------------------
// Glow (07 §7.4)
// ---------------------------------------------------------------------------

/** Glow colour channels (0–255) and intensity, written per frame by `GlowDriver` (names in `glow/glow.ts`). */
export const glowR = createGlobalVar('glow-r');
export const glowG = createGlobalVar('glow-g');
export const glowB = createGlobalVar('glow-b');
export const glowI = createGlobalVar('glow-i');

/** Full three-layer glow (pads, buttons): `box-shadow: var(glowShadow)` on a `glowHost` element. */
export const glowShadow = createVar('glow-shadow');
/** Small-element glow: sm + md layers only (chips, LEDs, meter fills). */
export const glowChipShadow = createVar('glow-chip-shadow');
/** Outline ring in the glow colour plus bloom (queued pads, 07 §7.3): never below a faint ring so the outline stays visible. */
export const glowRingShadow = createVar('glow-ring-shadow');
/** The same glow as an SVG/CSS `filter` (knob value arcs, fader fills drawn as strokes). */
export const glowFilter = createVar('glow-filter');
/** Chip core: content colour lifted toward white by `coreLift × g` (07 §7.3). */
export const glowCore = createVar('glow-core');
/** The glow colour itself, opaque (fills, strokes, LED dots). */
export const glowColor = createVar('glow-color');

const glowRgb = `${glowR} ${glowG} ${glowB}`;
const layer = (radius: string, alpha: string): string => `0 0 ${radius} rgb(${glowRgb} / calc(${alpha} * ${glowI}))`;

/**
 * Declares the glow custom properties on the element that owns the glow
 * colour. Defaults: no glow (intensity 0), so an element renders correctly
 * before its driver or static style writes the channels.
 */
export const glowHost = style({
  vars: {
    [glowR]: '255',
    [glowG]: '255',
    [glowB]: '255',
    [glowI]: '0',
    [glowColor]: `rgb(${glowRgb})`,
    [glowShadow]: [
      layer(vars.glow.radius.sm, vars.glow.layerAlpha.sm),
      layer(vars.glow.radius.md, vars.glow.layerAlpha.md),
      layer(vars.glow.radius.lg, vars.glow.layerAlpha.lg),
    ].join(', '),
    [glowChipShadow]: [
      layer(vars.glow.radius.sm, vars.glow.layerAlpha.sm),
      layer(vars.glow.radius.md, vars.glow.layerAlpha.md),
    ].join(', '),
    [glowRingShadow]: `0 0 0 2px rgb(${glowRgb} / max(0.35, ${glowI})), 0 0 14px rgb(${glowRgb} / calc(0.8 * ${glowI}))`,
    [glowFilter]: `drop-shadow(0 0 calc(${vars.glow.radius.sm} * 0.66) rgb(${glowRgb} / calc(${vars.glow.layerAlpha.sm} * ${glowI})))`,
    [glowCore]: `color-mix(in oklab, rgb(${glowRgb}), ${vars.color.lift} calc(${vars.glow.coreLift} * ${glowI} * 100%))`,
  },
  selectors: {
    [lowFx]: {
      vars: {
        [glowShadow]: layer(vars.glow.lowFxRadius, vars.glow.lowFxAlpha),
        [glowChipShadow]: layer(vars.glow.lowFxRadius, vars.glow.lowFxAlpha),
        [glowRingShadow]: `0 0 0 2px rgb(${glowRgb} / max(0.35, ${glowI}))`,
        [glowFilter]: 'none',
      },
    },
  },
});

/**
 * Stale data overlay (07 §7.4): hatching over an element whose glow driver
 * reports stale data — the element itself or a part inside the glow host.
 */
export const staleHatch = style({
  selectors: {
    '&[data-glow-stale]::after, [data-glow-stale] &::after': {
      content: '""',
      position: 'absolute',
      inset: 0,
      borderRadius: 'inherit',
      backgroundImage: vars.texture.hatch,
      pointerEvents: 'none',
    },
  },
});

// ---------------------------------------------------------------------------
// Glass and elevation (07 §7.2)
// ---------------------------------------------------------------------------

const grainLayer = {
  content: '""',
  position: 'absolute',
  inset: 0,
  zIndex: -1,
  borderRadius: 'inherit',
  backgroundImage: vars.noise.image,
  backgroundSize: `${vars.noise.size} ${vars.noise.size}`,
  opacity: vars.noise.opacity,
  mixBlendMode: vars.noise.blend,
  pointerEvents: 'none',
} as const;

/** Gradient border drawn as a masked ring outside the padding box (prototype `.glass::after`). */
const edgeLayer = (gradient: string) =>
  ({
    content: '""',
    position: 'absolute',
    inset: '-1px',
    zIndex: -1,
    borderRadius: 'inherit',
    padding: '1px',
    backgroundImage: gradient,
    WebkitMask: `${vars.texture.maskSolid} content-box, ${vars.texture.maskSolid}`,
    WebkitMaskComposite: 'xor',
    mask: `${vars.texture.maskSolid} content-box, ${vars.texture.maskSolid}`,
    maskComposite: 'exclude',
    pointerEvents: 'none',
  }) as const;

const panelBackdrop = `blur(${vars.blur.panel}) saturate(${vars.blur.saturatePanel})`;
const popoverBackdrop = `blur(${vars.blur.popover}) saturate(${vars.blur.saturatePopover})`;

/**
 * Elevation 1: docked panels (07 §7.2 `GlassPanel`). Layers: backdrop blur,
 * fill + sheen, grain (`::before`), gradient edge (`::after`), inner top
 * highlight, outer shadow. Content sits above the pseudo layers (`isolation`).
 */
export const glassPanel = style({
  position: 'relative',
  isolation: 'isolate',
  backgroundColor: vars.color.glass.fill,
  backgroundImage: vars.texture.glassSheen,
  backdropFilter: panelBackdrop,
  border: '1px solid transparent',
  borderRadius: vars.radius.lg,
  boxShadow: `${vars.shadow.edgePanel}, ${vars.shadow.panel}`,
  selectors: {
    '&::before': grainLayer,
    '&::after': edgeLayer(vars.texture.glassEdge),
    [lowFx]: {
      backgroundColor: vars.color.glass.lowFx,
      backdropFilter: 'none',
      boxShadow: `${vars.shadow.edgePanel}, ${vars.shadow.lowFxPanel}`,
    },
    [`${lowFx}::before`]: { display: 'none' },
  },
});

/** Header sheen for panels with a header strip (07 §7.2 layer 4); compose with `glassPanel`. */
export const glassHeaderSheen = style({
  backgroundImage: `${vars.texture.headerSheen}, ${vars.texture.glassSheen}`,
});

/**
 * Glass panel over the 3D viewport: the backdrop is the pre-blurred viewport
 * copy drawn by `ViewportBackdrop` (07 §7.2, SC-07-5), so no `backdrop-filter`.
 * The fill moves to a layer above the copy (`viewportFill` in `glass.css.ts`),
 * because a stacking context paints its own background below its children.
 * Low-FX draws no copy and uses the solid fill.
 */
export const glassOverViewport = style({
  backgroundColor: 'transparent',
  backgroundImage: 'none',
  backdropFilter: 'none',
});

/** Nested panel inside glass: solid `fillStrong`, no own blur (07 §7.2 blur budget). */
export const glassNested = style({
  position: 'relative',
  backgroundColor: vars.color.glass.fillStrong,
  border: `1px solid ${vars.color.border.normal}`,
  borderRadius: vars.radius.md,
  boxShadow: vars.shadow.edgePanel,
  selectors: {
    [lowFx]: { backgroundColor: vars.color.glass.lowFx },
  },
});

/** Elevation 2: cards and controls on a panel; no own backdrop blur (07 §7.2). */
export const raisedCard = style({
  position: 'relative',
  backgroundColor: vars.color.glass.fillRaised,
  border: `1px solid ${vars.color.border.normal}`,
  borderRadius: vars.radius.md,
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
  selectors: {
    [lowFx]: { backgroundColor: vars.color.glass.lowFxRaised },
  },
});

/** Interactive raised card: hover lifts 1 px with `shadow.raisedHover` (07 §7.2). */
export const raisedCardInteractive = style({
  transitionProperty: 'transform, box-shadow',
  transitionDuration: vars.motion.duration.base,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    '&:hover, &[data-demo-state="hover"]': {
      transform: `translateY(calc(-1 * ${vars.press.lift}))`,
      boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raisedHover}`,
    },
  },
});

const popoverEnter = keyframes({
  from: { opacity: 0, transform: 'translateY(4px) scale(0.98)' },
  to: { opacity: 1, transform: 'none' },
});

/** Elevation 3: popovers, menus, sheets, modals (07 §7.2 `GlassPopover`), with the enter animation. */
export const glassFloating = style({
  position: 'relative',
  isolation: 'isolate',
  backgroundColor: vars.color.glass.fillFloating,
  backgroundImage: vars.texture.glassSheen,
  backdropFilter: popoverBackdrop,
  border: '1px solid transparent',
  borderRadius: vars.radius.xl,
  boxShadow: `${vars.shadow.edgeFloating}, ${vars.shadow.floating}`,
  zIndex: vars.z.floating,
  animationName: popoverEnter,
  animationDuration: vars.motion.duration.base,
  animationTimingFunction: vars.motion.easing.enter,
  animationFillMode: 'both',
  selectors: {
    '&::before': grainLayer,
    '&::after': edgeLayer(vars.texture.floatingEdge),
    [lowFx]: {
      backgroundColor: vars.color.glass.lowFxFloating,
      backdropFilter: 'none',
      boxShadow: `${vars.shadow.edgeFloating}, ${vars.shadow.lowFxFloating}`,
    },
    [`${lowFx}::before`]: { display: 'none' },
  },
});

/**
 * Small floating surfaces (tooltips, toasts): elevation-3 look without a
 * backdrop filter of their own (they are many and short-lived; 07 §7.2 blur
 * budget), so the fill is the strong one.
 */
export const floatingSolid = style({
  position: 'relative',
  backgroundColor: vars.color.glass.fillStrong,
  backgroundImage: vars.texture.glassSheen,
  border: `1px solid ${vars.color.border.hi}`,
  borderRadius: vars.radius.md,
  boxShadow: `${vars.shadow.edgeFloating}, ${vars.shadow.floating}`,
  selectors: {
    [lowFx]: {
      backgroundColor: vars.color.glass.lowFxFloating,
      boxShadow: `${vars.shadow.edgeFloating}, ${vars.shadow.lowFxFloating}`,
    },
  },
});

/** Elevation −1: inset wells (fader grooves, empty clip slots, value fields; 07 §7.3). */
export const well = style({
  backgroundColor: vars.color.well.fill,
  backgroundImage: vars.texture.wellFill,
  borderRadius: vars.radius.sm,
  boxShadow: vars.shadow.wellInset,
});

/** Page backdrop textures (prototype `.vignette` and `.grain`): absolutely positioned, inert. */
export const vignette = style({
  position: 'absolute',
  inset: 0,
  backgroundImage: vars.texture.vignette,
  pointerEvents: 'none',
});

export const grain = style({
  position: 'absolute',
  inset: 0,
  backgroundImage: vars.noise.image,
  backgroundSize: `${vars.noise.size} ${vars.noise.size}`,
  opacity: vars.noise.pageOpacity,
  mixBlendMode: vars.noise.blend,
  pointerEvents: 'none',
  selectors: {
    [lowFx]: { display: 'none' },
  },
});

/** Focus ring (07 §7.3: 2 px `accent.focus` at 2 px offset, outside any glow). */
export const focusRing = {
  outline: `${vars.focus.ring} solid ${vars.focus.color}`,
  outlineOffset: vars.focus.offset,
} as const;

/**
 * Native `<select>` with the design chevron (the `Select` widget's ▾, drawn in
 * token colour with two gradients): kept native so keyboard, screen readers
 * and `selectOption` behave as the platform does (M1c-A2 W12).
 */
export const selectChevron = {
  appearance: 'none',
  cursor: 'pointer',
  paddingRight: '24px',
  backgroundImage: `linear-gradient(45deg, transparent 50%, ${vars.color.text.secondary} 50%), linear-gradient(135deg, ${vars.color.text.secondary} 50%, transparent 50%)`,
  backgroundPosition: 'calc(100% - 13px) 55%, calc(100% - 8px) 55%',
  backgroundSize: '5px 5px, 5px 5px',
  backgroundRepeat: 'no-repeat',
} as const;

/** Visually hidden but announced (state labels next to glyphs, 07 §22.1). */
export const visuallyHidden = style({
  position: 'absolute',
  width: '1px',
  height: '1px',
  margin: '-1px',
  padding: 0,
  overflow: 'hidden',
  clipPath: 'inset(50%)',
  whiteSpace: 'nowrap',
  border: 0,
});
