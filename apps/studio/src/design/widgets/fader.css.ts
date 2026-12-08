import { createVar, style, styleVariants } from '@vanilla-extract/css';

import { glowChipShadow, glowColor, glowHost, glowI, staleHatch, well } from '../recipes.css';
import { vars } from '../tokens.css';

/** Normalised value 0–1 (set inline from the value; user input, not engine data). */
export const norm = createVar('fader-norm');
export const ghostNorm = createVar('fader-ghost');
/** Travel length (07 §7.3: 120 px strip; Show: full column). */
export const length = createVar('fader-length');
const capLong = createVar('fader-cap-long');
const capShort = createVar('fader-cap-short');

export const root = style([
  glowHost,
  {
    position: 'relative',
    display: 'inline-flex',
    alignItems: 'center',
    gap: '6px',
    userSelect: 'none',
    selectors: {
      '&[data-orientation="vertical"]': { flexDirection: 'column' },
      '&[data-orientation="horizontal"]': { flexDirection: 'row' },
      '&[data-disabled]': { opacity: 0.4 },
    },
  },
]);

export const size = styleVariants({
  default: { vars: { [capLong]: '28px', [capShort]: '14px' } },
  show: { vars: { [capLong]: '48px', [capShort]: '24px' } },
});

export const frame = style({
  position: 'relative',
  flex: 'none',
  touchAction: 'none',
  outline: 'none',
  cursor: 'pointer',
  selectors: {
    '[data-orientation="vertical"] > &': { width: `calc(${capLong} + 12px)`, height: length },
    '[data-orientation="horizontal"] > &': { height: `calc(${capLong} + 12px)`, width: length },
    '&:focus-visible, [data-demo-state="focus"] > &': {
      outline: `${vars.focus.ring} solid ${vars.focus.color}`,
      outlineOffset: vars.focus.offset,
      borderRadius: vars.radius.sm,
    },
    '[data-disabled] > &': { cursor: 'not-allowed' },
  },
});

export const groove = style([
  well,
  staleHatch,
  {
    position: 'absolute',
    overflow: 'hidden',
    borderRadius: vars.radius.xs,
    selectors: {
      '[data-orientation="vertical"] &': {
        left: 'calc(50% - 3px)',
        width: '6px',
        top: `calc(${capShort} / 2)`,
        bottom: `calc(${capShort} / 2)`,
      },
      '[data-orientation="horizontal"] &': {
        top: 'calc(50% - 3px)',
        height: '6px',
        left: `calc(${capShort} / 2)`,
        right: `calc(${capShort} / 2)`,
      },
    },
  },
]);

/** Value fill: track colour, brightness and glow from the live meter level (07 §7.3, §7.4). */
export const fill = style({
  position: 'absolute',
  backgroundColor: glowColor,
  opacity: `calc(0.35 + 0.65 * ${glowI})`,
  boxShadow: glowChipShadow,
  selectors: {
    '[data-orientation="vertical"] &': { left: 0, right: 0, bottom: 0, height: `calc(${norm} * 100%)` },
    '[data-orientation="horizontal"] &': { top: 0, bottom: 0, left: 0, width: `calc(${norm} * 100%)` },
  },
});

const capPlacement = (n: string) =>
  ({
    '[data-orientation="vertical"] &': {
      left: `calc(50% - ${capLong} / 2)`,
      width: capLong,
      height: capShort,
      top: `calc((1 - ${n}) * (${length} - ${capShort}))`,
    },
    '[data-orientation="horizontal"] &': {
      top: `calc(50% - ${capLong} / 2)`,
      height: capLong,
      width: capShort,
      left: `calc(${n} * (${length} - ${capShort}))`,
    },
  }) as const;

export const cap = style({
  position: 'absolute',
  borderRadius: vars.radius.xs,
  backgroundImage: `${vars.bevel.convex}, ${vars.texture.capBar}`,
  boxShadow: `${vars.shadow.specularTop}, ${vars.shadow.capDrop}`,
  cursor: 'grab',
  transitionProperty: 'transform, box-shadow',
  transitionDuration: vars.motion.duration.base,
  transitionTimingFunction: vars.motion.easing.release,
  selectors: {
    ...capPlacement(norm),
    [`${frame}:hover > &, [data-demo-state="hover"] &`]: {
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

/** Three grip lines: 1 px light over 1 px dark (07 §7.3). */
export const grip = style({
  position: 'absolute',
  backgroundColor: vars.color.highlight.gripLight,
  boxShadow: vars.shadow.gripLine,
  selectors: {
    '[data-orientation="vertical"] &': { left: '22%', right: '22%', height: '1px' },
    '[data-orientation="horizontal"] &': { top: '22%', bottom: '22%', width: '1px' },
  },
});

/** Hardware position when it differs from the value (07 §16.2 ghost takeover). */
export const ghostCap = style({
  position: 'absolute',
  borderRadius: vars.radius.xs,
  border: `1px dashed ${vars.color.state.ghost}`,
  pointerEvents: 'none',
  selectors: capPlacement(ghostNorm),
});

export const ghostLink = style({
  position: 'absolute',
  pointerEvents: 'none',
  selectors: {
    '[data-orientation="vertical"] &': {
      left: '50%',
      borderLeft: `1px dotted ${vars.color.state.ghost}`,
      top: `calc((1 - max(${norm}, ${ghostNorm})) * (${length} - ${capShort}) + ${capShort} / 2)`,
      height: `calc(abs(${norm} - ${ghostNorm}) * (${length} - ${capShort}))`,
    },
    '[data-orientation="horizontal"] &': {
      top: '50%',
      borderTop: `1px dotted ${vars.color.state.ghost}`,
      left: `calc(min(${norm}, ${ghostNorm}) * (${length} - ${capShort}) + ${capShort} / 2)`,
      width: `calc(abs(${norm} - ${ghostNorm}) * (${length} - ${capShort}))`,
    },
  },
});

export const text = style({
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'center',
  gap: '2px',
  minWidth: 0,
  maxWidth: '100%',
});

export const label = style({
  maxWidth: '100%',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
  whiteSpace: 'nowrap',
});

export const value = style({
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.primary,
});

/**
 * Badges (live override, holder) float just above the top end of the travel, never shifting the
 * layout and never covering the travel: a cap at full scale stays grabbable.
 */
export const badgeSlot = style({
  position: 'absolute',
  zIndex: 1,
  display: 'flex',
  flexDirection: 'column',
  alignItems: 'center',
  gap: '4px',
  selectors: {
    '[data-orientation="vertical"] > &': { bottom: 'calc(100% + 2px)', left: '50%', transform: 'translateX(-50%)' },
    '[data-orientation="horizontal"] > &': { top: '-22px', left: 0 },
  },
});
