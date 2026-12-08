import { style } from '@vanilla-extract/css';

import {
  focusRing,
  glassFloating,
  glassOverViewport,
  glowChipShadow,
  glowColor,
  glowHost,
  lowFx,
} from '../recipes.css';
import { vars } from '../tokens.css';

/** Floating glass toolbar (elevation 3; 07 §9.2 floating stage toolbars). */
export const toolbar = style([
  glassFloating,
  {
    display: 'inline-flex',
    alignItems: 'center',
    gap: '3px',
    padding: '4px',
    borderRadius: vars.radius.lg,
    zIndex: 'auto',
    selectors: {
      '&[aria-orientation="vertical"]': { flexDirection: 'column' },
    },
  },
]);

/**
 * Over the 3D viewport the toolbar never uses `backdrop-filter` (07 §7.2,
 * SC-07-5): it draws the pre-blurred viewport copy when given one, else the
 * strong solid fill.
 */
export const overViewport = style([
  glassOverViewport,
  {
    selectors: {
      '&:not([data-viewport-copy])': { backgroundColor: vars.color.glass.fillStrong },
      [lowFx]: { backgroundColor: vars.color.glass.lowFxFloating },
    },
  },
]);

/** Thin divider between tool groups. */
export const separator = style({
  flex: 'none',
  alignSelf: 'stretch',
  width: '1px',
  margin: '3px 2px',
  backgroundColor: vars.color.border.normal,
  selectors: {
    '[aria-orientation="vertical"] > &': { width: 'auto', height: '1px', margin: '2px 3px' },
  },
});

/** Square raised icon button (07 §7.3 Button recipe; 28 px ≥ Build target 24 px). */
export const tool = style([
  glowHost,
  {
    position: 'relative',
    display: 'inline-grid',
    placeItems: 'center',
    flex: 'none',
    width: '30px',
    height: '30px',
    padding: 0,
    border: `1px solid ${vars.color.border.normal}`,
    borderRadius: vars.radius.sm,
    backgroundColor: vars.color.glass.fillRaised,
    backgroundImage: vars.bevel.convex,
    boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
    color: vars.color.text.secondary,
    font: 'inherit',
    fontSize: vars.type.ui.size.lg,
    lineHeight: 1,
    cursor: 'pointer',
    outline: 'none',
    transitionProperty: 'transform, box-shadow, color',
    transitionDuration: vars.motion.duration.fast,
    transitionTimingFunction: vars.motion.easing.standard,
    selectors: {
      [lowFx]: { backgroundColor: vars.color.glass.lowFxRaised },
      '&:hover:not([aria-disabled="true"]), &[data-demo-state="hover"]': {
        color: vars.color.text.primary,
        transform: `translateY(calc(-1 * ${vars.press.lift}))`,
        boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raisedHover}`,
      },
      '&:active:not([aria-disabled="true"]), &[data-demo-state="pressed"]': {
        transform: `translateY(${vars.press.sink.button})`,
        backgroundImage: vars.bevel.concave,
        boxShadow: vars.shadow.pressedInset,
        transitionDuration: vars.motion.duration.press,
        transitionTimingFunction: vars.motion.easing.press,
      },
      '&[aria-pressed="true"]': { color: vars.color.text.primary },
      '&:focus-visible, &[data-demo-state="focus"]': focusRing,
      '&[aria-disabled="true"]': { opacity: 0.4, cursor: 'not-allowed' },
    },
  },
]);

/** LED chip on the active tool (07 §7.3 Button "On": 6 px LED dot with `glow` at `glow.active`). */
export const led = style({
  position: 'absolute',
  top: '3px',
  right: '3px',
  width: '5px',
  height: '5px',
  borderRadius: vars.radius.pill,
  backgroundColor: glowColor,
  boxShadow: glowChipShadow,
  pointerEvents: 'none',
});

export const glyph = style({
  pointerEvents: 'none',
});
