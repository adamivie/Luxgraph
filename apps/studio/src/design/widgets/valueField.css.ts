import { keyframes, style } from '@vanilla-extract/css';

import { well } from '../recipes.css';
import { vars } from '../tokens.css';

const shake = keyframes({
  '0%, 100%': { transform: 'translateX(0)' },
  '25%': { transform: 'translateX(-3px)' },
  '75%': { transform: 'translateX(3px)' },
});

/** Shallow well with monospace tabular digits (07 §7.3 ValueField). */
export const field = style([
  well,
  {
    position: 'relative',
    display: 'inline-flex',
    alignItems: 'baseline',
    gap: '4px',
    minWidth: '72px',
    height: vars.touch.buildTarget,
    padding: '0 8px',
    borderRadius: vars.radius.sm,
    fontFamily: vars.type.mono.family,
    fontFeatureSettings: vars.type.mono.features,
    fontSize: vars.type.mono.size.md,
    lineHeight: vars.touch.buildTarget,
    color: vars.color.text.primary,
    cursor: 'ew-resize',
    userSelect: 'none',
    touchAction: 'none',
    outline: 'none',
    selectors: {
      '&:hover:not([data-disabled]), &[data-demo-state="hover"]': { boxShadow: vars.shadow.wellHover },
      '&[data-dragging], &[data-demo-state="pressed"]': { color: vars.color.accent.focus },
      '&:focus-visible, &[data-demo-state="focus"], &:focus-within': {
        outline: `${vars.focus.ring} solid ${vars.focus.color}`,
        outlineOffset: vars.focus.offset,
      },
      '&[data-invalid]': {
        outline: `1px solid ${vars.color.state.error}`,
        outlineOffset: '0',
        animationName: shake,
        animationDuration: vars.motion.duration.shake,
        animationTimingFunction: vars.motion.easing.standard,
      },
      '&[data-disabled]': { opacity: 0.4, cursor: 'not-allowed' },
      '&[data-editing]': { cursor: 'text' },
    },
  },
]);

export const number = style({ marginLeft: 'auto' });

export const unit = style({
  color: vars.color.text.secondary,
  fontSize: vars.type.mono.size.sm,
});

export const input = style({
  width: '100%',
  minWidth: 0,
  padding: 0,
  border: 'none',
  background: 'transparent',
  color: vars.color.text.primary,
  font: 'inherit',
  fontFeatureSettings: 'inherit',
  textAlign: 'right',
  outline: 'none',
});
