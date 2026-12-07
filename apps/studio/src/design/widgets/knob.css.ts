import { createVar, style, styleVariants } from '@vanilla-extract/css';

import { glowColor, glowFilter, glowHost } from '../recipes.css';
import { vars } from '../tokens.css';

/** Knob box and cap sizes (07 §7.3: compact / default / Show; `large` for feature controls). */
export const box = createVar('knob-box');
export const cap = createVar('knob-cap');

export const root = style([
  glowHost,
  {
    display: 'inline-flex',
    flexDirection: 'column',
    alignItems: 'center',
    gap: '6px',
    minWidth: 0,
    userSelect: 'none',
    selectors: {
      '&[data-disabled]': { opacity: 0.4 },
    },
  },
]);

export const size = styleVariants({
  compact: { vars: { [box]: '34px', [cap]: '20px' } },
  default: { vars: { [box]: '44px', [cap]: '26px' } },
  show: { vars: { [box]: '64px', [cap]: '40px' } },
  large: { vars: { [box]: '96px', [cap]: '52px' } },
});

export const control = style({
  position: 'relative',
  width: box,
  height: box,
  borderRadius: '50%',
  cursor: 'ns-resize',
  touchAction: 'none',
  outline: 'none',
  selectors: {
    '&:focus-visible, [data-demo-state="focus"] > &': {
      outline: `${vars.focus.ring} solid ${vars.focus.color}`,
      outlineOffset: vars.focus.offset,
    },
    '[data-disabled] > &': { cursor: 'not-allowed' },
  },
});

export const arcs = style({
  position: 'absolute',
  inset: 0,
  width: '100%',
  height: '100%',
  overflow: 'visible',
  pointerEvents: 'none',
});

export const trackShade = style({ fill: 'none', stroke: vars.color.well.fill, strokeLinecap: 'round' });
export const trackLight = style({ fill: 'none', stroke: vars.color.well.edgeLight, strokeLinecap: 'round' });
export const valueArc = style({
  fill: 'none',
  stroke: glowColor,
  strokeLinecap: 'round',
  filter: glowFilter,
});

export const capBody = style({
  position: 'absolute',
  left: `calc((${box} - ${cap}) / 2)`,
  top: `calc((${box} - ${cap}) / 2)`,
  width: cap,
  height: cap,
  borderRadius: '50%',
  overflow: 'hidden',
  boxShadow: `${vars.shadow.capRing}, ${vars.shadow.capDrop}`,
  transitionProperty: 'transform, box-shadow',
  transitionDuration: vars.motion.duration.base,
  transitionTimingFunction: vars.motion.easing.release,
  selectors: {
    [`${control}:hover > &, [data-demo-state="hover"] &`]: {
      transform: `translateY(calc(-1 * ${vars.press.lift}))`,
      boxShadow: `${vars.shadow.capRing}, ${vars.shadow.capHover}`,
    },
    [`[data-dragging] &, [data-demo-state="pressed"] &`]: {
      transform: `translateY(${vars.press.sink.knob})`,
      boxShadow: `${vars.shadow.capRing}, ${vars.shadow.pressed}`,
      transitionDuration: vars.motion.duration.press,
      transitionTimingFunction: vars.motion.easing.press,
    },
    '[data-disabled] &': { transform: 'none', boxShadow: `${vars.shadow.capRing}, ${vars.shadow.capDrop}` },
  },
});

export const brush = style({
  position: 'absolute',
  inset: 0,
  backgroundImage: vars.texture.knobBrush,
  borderRadius: '50%',
});

export const pointer = style({
  position: 'absolute',
  left: 'calc(50% - 1px)',
  top: '8%',
  width: '2px',
  height: '30%',
  borderRadius: '1px',
  backgroundColor: vars.color.text.primary,
});

export const spec = style({
  position: 'absolute',
  inset: 0,
  borderRadius: '50%',
  backgroundImage: vars.texture.knobSpec,
  pointerEvents: 'none',
  selectors: {
    [`${control}:hover &, [data-demo-state="hover"] &`]: { backgroundImage: vars.texture.knobSpecHover },
    [`[data-dragging] &, [data-demo-state="pressed"] &`]: { backgroundImage: vars.texture.knobSpecPressed },
  },
});

export const label = style({
  maxWidth: '100%',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
});

export const value = style({
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.primary,
});

export const badges = style({
  display: 'flex',
  gap: '4px',
  minHeight: '14px',
});

export const badge = style({
  display: 'inline-grid',
  placeItems: 'center',
  minWidth: '14px',
  height: '14px',
  padding: '0 3px',
  borderRadius: vars.radius.xs,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  lineHeight: 1,
  color: vars.color.text.onAccent,
  backgroundColor: vars.color.text.secondary,
  selectors: {
    '&[data-badge="live"]': { backgroundColor: vars.color.state.live },
    '&[data-badge="mapped"]': { backgroundColor: vars.color.accent.ui },
    '&[data-badge="automated"]': { backgroundColor: vars.color.state.ok },
  },
});
