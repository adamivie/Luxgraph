import { createVar, style } from '@vanilla-extract/css';

import {
  glowColor,
  glowHost,
  glowRingShadow,
  glowShadow,
  lowFx,
  reducedMotionQuery,
  reducedMotionSetting,
  staleHatch,
} from '../recipes.css';
import { vars } from '../tokens.css';

/** Tile fill: clip colour at the state's OKLCh L (computed from the Document colour). */
export const fillColor = createVar('pad-fill');
/** Pointer tilt (≤ `press.tiltMax`), written on pointermove (desktop hover only). */
export const tiltX = createVar('pad-tilt-x');
export const tiltY = createVar('pad-tilt-y');
/** Loop position 0–1 for the playing progress line. */
export const progress = createVar('pad-progress');

const hoverSel = '&:hover:not([data-disabled]):not([data-state="empty"]), &[data-demo-state="hover"]';
const pressedSel = '&[data-pressing]:not([data-disabled]), &[data-demo-state="pressed"]';

const restShadow = `${vars.shadow.specularTop}, ${vars.shadow.bevelBottom}, ${vars.shadow.raised}`;

/** Clip pad / ClipSlot (07 §7.3, §12.2). State and colour come from data attributes and variables. */
export const pad = style([
  glowHost,
  staleHatch,
  {
    position: 'relative',
    display: 'block',
    width: '100%',
    minWidth: 0,
    height: '64px',
    margin: 0,
    padding: '8px 10px 0 16px',
    border: `1px solid ${vars.color.border.normal}`,
    borderRadius: vars.radius.pad,
    overflow: 'hidden',
    textAlign: 'left',
    color: vars.color.text.primary,
    font: 'inherit',
    cursor: 'pointer',
    userSelect: 'none',
    touchAction: 'manipulation',
    backgroundColor: fillColor,
    backgroundImage: `${vars.texture.sheen}, ${vars.bevel.convex}`,
    boxShadow: restShadow,
    vars: { [tiltX]: '0deg', [tiltY]: '0deg', [progress]: '0' },
    transform: 'none',
    transitionProperty: 'transform, box-shadow',
    transitionDuration: vars.motion.duration.base,
    transitionTimingFunction: vars.motion.easing.release,
    selectors: {
      '&[data-size="show"]': { minWidth: vars.touch.showTarget, minHeight: vars.touch.showTarget, height: 'auto' },
      [hoverSel]: {
        transform: `perspective(${vars.press.perspective}) rotateX(${tiltX}) rotateY(${tiltY}) translateY(calc(-1 * ${vars.press.lift}))`,
        boxShadow: `${vars.shadow.specularTopHover}, ${vars.shadow.bevelBottom}, ${vars.shadow.raisedHover}`,
      },
      [pressedSel]: {
        transform: `translateY(${vars.press.sink.pad})`,
        backgroundImage: `${vars.texture.sheen}, ${vars.bevel.concave}`,
        boxShadow: `${vars.shadow.specularTopPressed}, ${vars.shadow.pressedInset}, ${vars.shadow.pressed}`,
        transitionDuration: vars.motion.duration.press,
        transitionTimingFunction: vars.motion.easing.press,
      },
      // Multi-selection (07 §12.4): an inner accent ring that never hides the state glow.
      '&[data-selected]::before': {
        content: '""',
        position: 'absolute',
        inset: '2px',
        borderRadius: 'inherit',
        border: `2px solid ${vars.color.accent.ui}`,
        pointerEvents: 'none',
      },
      '&[data-demo-state="focus"]': {
        outline: `${vars.focus.ring} solid ${vars.focus.color}`,
        outlineOffset: vars.focus.offset,
      },
      // Playing: full glow in the live colour (07 §7.3).
      '&[data-state="playing"], &[data-state="recording"]': { boxShadow: `${restShadow}, ${glowShadow}` },
      '&[data-state="playing"]:hover:not([data-disabled]), &[data-state="playing"][data-demo-state="hover"]': {
        boxShadow: `${vars.shadow.specularTopHover}, ${vars.shadow.bevelBottom}, ${vars.shadow.raisedHover}, ${glowShadow}`,
      },
      // Queued / stopping: blinking outline phase-locked to the beat (07 §7.3).
      '&[data-state="queued"], &[data-state="stopping"]': {
        borderColor: 'transparent',
        boxShadow: `${restShadow}, ${glowRingShadow}`,
      },
      '&[data-state="empty"]': {
        backgroundColor: vars.color.well.fill,
        backgroundImage: vars.texture.wellFill,
        border: 'none',
        boxShadow: vars.shadow.wellInset,
        cursor: 'default',
      },
      '&[data-state="empty"][data-has-stop]': { cursor: 'pointer' },
      '&[data-state="empty"][data-has-stop]:hover': { boxShadow: vars.shadow.wellHover },
      '&[data-disabled]': { opacity: 0.4, cursor: 'not-allowed', boxShadow: restShadow, transform: 'none' },
      [lowFx]: { vars: { [tiltX]: '0deg', [tiltY]: '0deg' } },
      [reducedMotionSetting]: { vars: { [tiltX]: '0deg', [tiltY]: '0deg' } },
      // Reduced motion: queued pads stop blinking and show stripes + "Q" (07 §7.5).
      [`${reducedMotionSetting}[data-state="queued"]`]: {
        backgroundImage: `${vars.texture.queuedStripes}, ${vars.texture.sheen}, ${vars.bevel.convex}`,
      },
    },
    '@media': {
      [reducedMotionQuery]: {
        vars: { [tiltX]: '0deg', [tiltY]: '0deg' },
        selectors: {
          '&[data-state="queued"]': {
            backgroundImage: `${vars.texture.queuedStripes}, ${vars.texture.sheen}, ${vars.bevel.convex}`,
          },
        },
      },
    },
  },
]);

/** The full-height colour chip at the tile's left edge (prototype pads). */
export const chip = style({
  position: 'absolute',
  left: '5px',
  top: '8px',
  bottom: '8px',
});

/**
 * Label rows. Positioned so they paint above the absolutely positioned thumbnail
 * (an in-flow box paints under positioned siblings, which dimmed the playing label).
 */
export const head = style({
  position: 'relative',
  display: 'flex',
  alignItems: 'baseline',
  justifyContent: 'space-between',
  gap: '6px',
  minWidth: 0,
});

export const name = style({
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.strong,
});

export const meta = style({
  flex: 'none',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.primary,
});

export const status = style({
  position: 'relative',
  display: 'block',
  marginTop: '4px',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.primary,
});

export const emptyGlyph = style({
  position: 'absolute',
  inset: 0,
  display: 'grid',
  placeItems: 'center',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
});

/** Loop progress, 2 px at the bottom edge in the glow colour (07 §12.2). */
export const progressLine = style({
  position: 'absolute',
  left: 0,
  bottom: 0,
  height: '2px',
  width: `calc(${progress} * 100%)`,
  backgroundColor: glowColor,
});

/** Error corner (07 §12.2: red ✕ corner; the tile stays launchable). */
export const errorCorner = style({
  position: 'absolute',
  top: 0,
  right: 0,
  display: 'grid',
  placeItems: 'center',
  width: '16px',
  height: '16px',
  borderBottomLeftRadius: vars.radius.sm,
  backgroundColor: vars.color.state.error,
  color: vars.color.text.onAccent,
  fontSize: vars.type.mono.size.xs,
  fontWeight: vars.type.ui.weight.heavy,
});

/**
 * Live thumbnail / poster layer (07 §12.2): fills the tile under the label.
 * The light shows near full strength ("light as content", VD-5); a well-coloured
 * scrim behind the label rows (top and bottom) keeps the text legible instead
 * of dimming the whole picture. A stopped clip's poster stays dimmed.
 */
export const thumb = style({
  position: 'absolute',
  inset: 0,
  pointerEvents: 'none',
  opacity: 0.92,
  selectors: {
    '[data-state="stopped"] > &': { opacity: 0.4 },
    '&::after': {
      content: '""',
      position: 'absolute',
      inset: 0,
      backgroundImage: `linear-gradient(to bottom, ${vars.color.well.fill} 0%, transparent 34%, transparent 62%, ${vars.color.well.fill} 100%)`,
      opacity: 0.78,
    },
  },
});
