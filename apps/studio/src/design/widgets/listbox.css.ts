import { style } from '@vanilla-extract/css';

import { focusRing, glassFloating, lowFx, well } from '../recipes.css';
import { vars } from '../tokens.css';

/**
 * Shared look of the M1c pickers: the raised trigger (Select, SwatchPicker),
 * the floating listbox layer (Select, TagInput suggestions) and its options.
 */

/** Raised trigger (07 §7.3 Button "Off" recipe) with a chevron. */
export const trigger = style({
  position: 'relative',
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  minWidth: '96px',
  maxWidth: '100%',
  height: vars.touch.buildTarget,
  padding: '0 8px 0 10px',
  border: `1px solid ${vars.color.border.normal}`,
  borderRadius: vars.radius.sm,
  backgroundColor: vars.color.glass.fillRaised,
  backgroundImage: vars.bevel.convex,
  boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  textAlign: 'left',
  cursor: 'pointer',
  outline: 'none',
  transitionProperty: 'transform, box-shadow',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    [lowFx]: { backgroundColor: vars.color.glass.lowFxRaised },
    '&:hover:not(:disabled), &[data-demo-state="hover"]': {
      transform: `translateY(calc(-1 * ${vars.press.lift}))`,
      boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raisedHover}`,
    },
    '&:active:not(:disabled), &[aria-expanded="true"], &[data-demo-state="pressed"]': {
      transform: `translateY(${vars.press.sink.button})`,
      backgroundImage: vars.bevel.concave,
      boxShadow: vars.shadow.pressedInset,
      transitionDuration: vars.motion.duration.press,
      transitionTimingFunction: vars.motion.easing.press,
    },
    '&:focus-visible, &[data-demo-state="focus"]': focusRing,
    '&:disabled': { opacity: 0.4, cursor: 'not-allowed' },
  },
});

export const triggerText = style({
  flex: '1 1 auto',
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  selectors: {
    '&[data-placeholder]': { color: vars.color.text.muted },
  },
});

export const chevron = style({
  flex: 'none',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.secondary,
});

/** Floating listbox layer (elevation 3, portalled; never moves focus). */
export const layer = style([
  glassFloating,
  {
    position: 'fixed',
    zIndex: vars.z.floating,
    display: 'flex',
    flexDirection: 'column',
    gap: '4px',
    minWidth: '160px',
    maxWidth: '360px',
    maxHeight: '320px',
    padding: '6px',
    borderRadius: vars.radius.lg,
  },
]);

export const search = style([
  well,
  {
    flex: 'none',
    height: vars.touch.buildTarget,
    padding: '0 8px',
    border: 'none',
    color: vars.color.text.primary,
    font: 'inherit',
    fontSize: vars.type.ui.size.sm,
    outline: 'none',
    selectors: {
      '&:focus-visible': focusRing,
      '&::placeholder': { color: vars.color.text.muted },
    },
  },
]);

export const list = style({
  flex: '1 1 auto',
  minHeight: 0,
  margin: 0,
  padding: 0,
  listStyle: 'none',
  overflowY: 'auto',
});

export const option = style({
  display: 'flex',
  alignItems: 'baseline',
  gap: '8px',
  minHeight: vars.touch.buildTarget,
  padding: '4px 8px',
  borderRadius: vars.radius.sm,
  color: vars.color.text.primary,
  fontSize: vars.type.ui.size.sm,
  cursor: 'pointer',
  selectors: {
    '&[data-active]': {
      backgroundColor: vars.color.glass.fillRaised,
      boxShadow: vars.shadow.edgeRaised,
    },
    '&[aria-selected="true"]': { color: vars.color.accent.ui },
    '&[aria-disabled="true"]': { opacity: 0.4, cursor: 'not-allowed' },
  },
});

export const check = style({
  width: '12px',
  flex: 'none',
  color: vars.color.accent.ui,
  fontSize: vars.type.ui.size.xs,
});

export const optionLabel = style({
  flex: '1 1 auto',
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
});

export const optionDetail = style({
  flex: 'none',
  color: vars.color.text.secondary,
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.sm,
});

export const empty = style({
  padding: '6px 8px',
  color: vars.color.text.muted,
  fontSize: vars.type.ui.size.sm,
});
