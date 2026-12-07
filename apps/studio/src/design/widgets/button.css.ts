import { createVar, style, styleVariants } from '@vanilla-extract/css';

import { glowChipShadow, glowColor, glowHost, glowShadow, lowFx } from '../recipes.css';
import { vars } from '../tokens.css';

/** Hold-to-confirm progress 0–1 (written per frame while held). */
export const holdProgress = createVar('hold-progress');

const pressedSel = '&:active:not([data-disabled]), &[data-pressing], &[data-demo-state="pressed"]';
const hoverSel = '&:hover:not([data-disabled]), &[data-demo-state="hover"]';

/** Raised bevelled button (07 §7.3 Button/Toggle "Off" recipe) with hover lift and press sink. */
export const button = style([
  glowHost,
  {
    position: 'relative',
    display: 'inline-flex',
    alignItems: 'center',
    justifyContent: 'center',
    gap: '8px',
    flex: 'none',
    border: `1px solid ${vars.color.border.normal}`,
    borderRadius: vars.radius.md,
    backgroundColor: vars.color.glass.fillRaised,
    backgroundImage: `${vars.texture.sheen}, ${vars.bevel.convex}`,
    boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
    color: vars.color.text.secondary,
    font: 'inherit',
    fontSize: vars.type.ui.size.md,
    fontWeight: vars.type.ui.weight.medium,
    whiteSpace: 'nowrap',
    cursor: 'pointer',
    userSelect: 'none',
    touchAction: 'manipulation',
    transitionProperty: 'transform, box-shadow, color',
    transitionDuration: vars.motion.duration.base,
    transitionTimingFunction: vars.motion.easing.release,
    selectors: {
      [hoverSel]: {
        transform: `translateY(calc(-1 * ${vars.press.lift}))`,
        color: vars.color.text.primary,
        boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raisedHover}`,
      },
      [pressedSel]: {
        transform: `translateY(${vars.press.sink.button})`,
        backgroundImage: `${vars.texture.sheen}, ${vars.bevel.concave}`,
        boxShadow: `${vars.shadow.pressedInset}, ${vars.shadow.pressed}`,
        transitionDuration: vars.motion.duration.press,
        transitionTimingFunction: vars.motion.easing.press,
      },
      '&[data-demo-state="focus"]': {
        outline: `${vars.focus.ring} solid ${vars.focus.color}`,
        outlineOffset: vars.focus.offset,
      },
      '&[data-disabled]': { opacity: 0.4, cursor: 'not-allowed' },
      '&[aria-pressed="true"], &[aria-selected="true"], &[data-selected]': { color: vars.color.text.primary },
      [lowFx]: { backgroundColor: vars.color.glass.lowFxRaised },
    },
  },
]);

/** Heights: Build ≥ 24 px, default 32 px, touch 44 px, Show 64 px (07 §7.3, §22.1). */
export const size = styleVariants({
  compact: {
    height: vars.touch.buildTarget,
    padding: '0 10px',
    fontSize: vars.type.ui.size.sm,
    borderRadius: vars.radius.sm,
  },
  default: { height: '32px', padding: '0 14px' },
  touch: { height: vars.touch.minTarget, padding: '0 16px' },
  show: {
    height: vars.touch.showTarget,
    minWidth: '120px',
    padding: '0 20px',
    fontSize: vars.type.ui.size.lg,
    borderRadius: vars.radius.lg,
  },
});

/** Icon-only buttons are square. */
export const iconOnly = style({ paddingLeft: 0, paddingRight: 0, aspectRatio: '1' });

/** Safety (Blackout / Panic, 07 §7.3): safety colours, permanent idle glow ring, steady alert when engaged. */
export const safety = style({
  borderColor: vars.color.safety.blackoutRing,
  color: vars.color.text.primary,
  fontWeight: vars.type.ui.weight.heavy,
  letterSpacing: '0.08em',
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}, ${glowShadow}`,
  selectors: {
    [hoverSel]: { boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raisedHover}, ${glowShadow}` },
    [pressedSel]: { boxShadow: `${vars.shadow.pressedInset}, ${vars.shadow.pressed}, ${glowShadow}` },
    '&[aria-pressed="true"]': { backgroundColor: vars.color.safety.engagedFill },
  },
});

/** Armed (outputs armed / record arm): pulsing glow ring in the armed colour (07 §7.4). */
export const armed = style({
  borderColor: vars.color.state.armed,
  color: vars.color.text.primary,
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}, ${glowShadow}`,
});

/** The luminous LED chip of an "On" toggle (07 §7.3): 7 px dot, glow md at `glow.active`. */
export const led = style({
  flex: 'none',
  width: '7px',
  height: '7px',
  borderRadius: '50%',
  backgroundColor: vars.color.led.off,
  selectors: {
    '[aria-pressed="true"] > &': {
      backgroundColor: glowColor,
      boxShadow: glowChipShadow,
    },
  },
});

/** Segmented-control variant: full-width 2 px luminous underline instead of the LED (07 §7.3). */
export const underline = style({
  position: 'absolute',
  left: '8px',
  right: '8px',
  bottom: '3px',
  height: '2px',
  borderRadius: '1px',
  backgroundColor: 'transparent',
  selectors: {
    '[aria-pressed="true"] > &, [aria-selected="true"] > &': {
      backgroundColor: glowColor,
      boxShadow: glowChipShadow,
    },
  },
});

/** Hold-to-confirm ring: a 2 px stroke that fills clockwise while held (07 §7.3). */
export const holdRing = style({
  position: 'absolute',
  inset: '-3px',
  width: 'calc(100% + 6px)',
  height: 'calc(100% + 6px)',
  overflow: 'visible',
  pointerEvents: 'none',
});

const ringRect = {
  x: '1px',
  y: '1px',
  width: 'calc(100% - 2px)',
  height: 'calc(100% - 2px)',
  rx: vars.radius.md,
} as const;

export const holdTrack = style({
  ...ringRect,
  fill: 'none',
  stroke: vars.color.border.normal,
  strokeWidth: 2,
});

export const holdFill = style({
  ...ringRect,
  fill: 'none',
  stroke: vars.color.safety.blackoutRing,
  strokeWidth: 2,
  strokeDasharray: '1 1',
  strokeDashoffset: `calc(1 - ${holdProgress})`,
  vars: { [holdProgress]: '0' },
});

export const glyph = style({
  fontFamily: vars.type.ui.family,
  lineHeight: 1,
});
