import { keyframes, style } from '@vanilla-extract/css';

import { glowChipShadow, glowColor, glowCore, glowHost, lowFx, reducedMotionQuery } from '../recipes.css';
import { vars } from '../tokens.css';

/**
 * Control badges (07 §7.3, §4.7): the interactive live-override chip `L Live`
 * and the "Held by …" chip of a preempted gesture. Both are glowing pills in
 * their state colour (glow channels set inline from tokens), sitting on the
 * control they describe.
 */
const pill = style([
  glowHost,
  {
    display: 'inline-flex',
    alignItems: 'center',
    gap: '4px',
    height: '18px',
    padding: '0 7px 0 3px',
    border: `1px solid ${glowColor}`,
    borderRadius: vars.radius.pill,
    backgroundColor: vars.color.glass.fillSunken,
    boxShadow: glowChipShadow,
    color: vars.color.text.primary,
    font: 'inherit',
    fontSize: vars.type.ui.size.xs,
    lineHeight: 1,
    whiteSpace: 'nowrap',
    selectors: {
      [lowFx]: { boxShadow: 'none', backgroundColor: vars.color.well.fill },
    },
  },
]);

export const live = style([
  pill,
  {
    cursor: 'pointer',
    transitionProperty: 'background-color, border-color',
    transitionDuration: vars.motion.duration.fast,
    transitionTimingFunction: vars.motion.easing.standard,
    selectors: {
      '&:hover, &[data-demo-state="hover"]': { backgroundColor: vars.color.glass.fillRaised },
      '&:active, &[data-demo-state="pressed"]': { backgroundColor: vars.color.well.fill },
      '&:focus-visible, &[data-demo-state="focus"]': {
        outline: `${vars.focus.ring} solid ${vars.focus.color}`,
        outlineOffset: vars.focus.offset,
      },
      '&[data-size="show"]': { height: '28px', padding: '0 12px 0 5px', fontSize: vars.type.ui.size.sm },
    },
  },
]);

/** The `L` glyph: a filled core in the live colour lifted toward white (chip core recipe). */
export const glyph = style({
  display: 'inline-grid',
  placeItems: 'center',
  minWidth: '12px',
  height: '12px',
  padding: '0 2px',
  borderRadius: vars.radius.xs,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  fontWeight: 700,
  color: vars.color.text.onAccent,
  backgroundColor: glowCore,
  selectors: {
    [`${live}[data-size="show"] &`]: { minWidth: '18px', height: '18px' },
  },
});

const holderIn = keyframes({
  from: { opacity: 0, transform: 'translateY(2px)' },
  to: { opacity: 1, transform: 'none' },
});

export const holder = style([
  pill,
  {
    animationName: holderIn,
    animationDuration: vars.motion.duration.fast,
    animationTimingFunction: vars.motion.easing.standard,
    '@media': { [reducedMotionQuery]: { animation: 'none' } },
  },
]);

export const avatar = style({
  display: 'inline-grid',
  placeItems: 'center',
  flex: 'none',
  width: '18px',
  height: '18px',
  borderRadius: vars.radius.pill,
  fontSize: vars.type.ui.size.xs,
  fontWeight: 700,
  lineHeight: 1,
  color: vars.color.text.onAccent,
  backgroundColor: glowColor,
  boxShadow: glowChipShadow,
  selectors: {
    [`${holder} &`]: { width: '14px', height: '14px' },
    '&[data-size="large"]': { width: '24px', height: '24px', fontSize: vars.type.ui.size.sm },
    [lowFx]: { boxShadow: 'none' },
  },
});

export const avatarHost = style([glowHost, { display: 'inline-flex' }]);
