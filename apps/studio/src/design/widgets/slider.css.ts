import { createVar, style } from '@vanilla-extract/css';

import { focusRing, glowChipShadow, glowColor, glowHost, well } from '../recipes.css';
import { vars } from '../tokens.css';

/** Normalised value 0–1 (user input, set inline). */
export const norm = createVar('slider-norm');
/** Track width. */
export const width = createVar('slider-width');

const CAP_W = '12px';
const CAP_H = '18px';

export const root = style([
  glowHost,
  {
    display: 'inline-flex',
    alignItems: 'center',
    gap: '8px',
    maxWidth: '100%',
    userSelect: 'none',
    selectors: {
      '&[data-disabled]': { opacity: 0.4 },
    },
  },
]);

/** The interactive frame: the slider role lives here, so the focus ring wraps groove and cap. */
export const frame = style({
  position: 'relative',
  display: 'inline-block',
  flex: 'none',
  width,
  maxWidth: '100%',
  height: vars.touch.buildTarget,
  touchAction: 'none',
  cursor: 'pointer',
  outline: 'none',
  borderRadius: vars.radius.xs,
  selectors: {
    '&:focus-visible, [data-demo-state="focus"] > &': focusRing,
    '[data-disabled] > &': { cursor: 'not-allowed' },
  },
});

/** Inset groove well (07 §7.3 fader recipe laid flat). */
export const groove = style([
  well,
  {
    position: 'absolute',
    top: 'calc(50% - 3px)',
    height: '6px',
    left: `calc(${CAP_W} / 2)`,
    right: `calc(${CAP_W} / 2)`,
    overflow: 'hidden',
    borderRadius: vars.radius.xs,
  },
]);

/** Value fill: the accent (or given colour) at `glow.active` with the chip glow. */
export const fill = style({
  position: 'absolute',
  top: 0,
  bottom: 0,
  left: 0,
  width: `calc(${norm} * 100%)`,
  backgroundColor: glowColor,
  opacity: 0.85,
  boxShadow: glowChipShadow,
});

/** Bevelled cap with a centre grip line. */
export const cap = style({
  position: 'absolute',
  top: `calc(50% - ${CAP_H} / 2)`,
  width: CAP_W,
  height: CAP_H,
  left: `calc(${norm} * (100% - ${CAP_W}))`,
  borderRadius: vars.radius.xs,
  backgroundImage: `${vars.bevel.convex}, ${vars.texture.capBar}`,
  boxShadow: `${vars.shadow.specularTop}, ${vars.shadow.capDrop}`,
  cursor: 'grab',
  transitionProperty: 'transform, box-shadow',
  transitionDuration: vars.motion.duration.base,
  transitionTimingFunction: vars.motion.easing.release,
  selectors: {
    [`${frame}:hover > &, [data-demo-state="hover"] &`]: {
      transform: `translateY(calc(-1 * ${vars.press.lift}))`,
      boxShadow: `${vars.shadow.specularTopHover}, ${vars.shadow.capHover}`,
    },
    '[data-dragging] &, [data-demo-state="pressed"] &': {
      cursor: 'grabbing',
      transform: `translateY(${vars.press.sink.fader}) scale(${vars.press.faderScale})`,
      boxShadow: `${vars.shadow.specularTopPressed}, ${vars.shadow.pressed}`,
      transitionDuration: vars.motion.duration.press,
      transitionTimingFunction: vars.motion.easing.press,
    },
  },
});

export const grip = style({
  position: 'absolute',
  top: '25%',
  bottom: '25%',
  left: 'calc(50% - 0.5px)',
  width: '1px',
  backgroundColor: vars.color.highlight.gripLight,
  boxShadow: vars.shadow.gripLine,
});

export const label = style({
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  whiteSpace: 'nowrap',
});

export const readout = style({
  minWidth: '44px',
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.primary,
  textAlign: 'right',
  whiteSpace: 'nowrap',
});
