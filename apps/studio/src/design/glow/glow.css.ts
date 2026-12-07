import { style, styleVariants } from '@vanilla-extract/css';

import { glowChipShadow, glowCore, glowHost, staleHatch } from '../recipes.css';
import { vars } from '../tokens.css';

/** Colour / glow chip (07 §7.3): core + bevel + sm/md bloom; hollow ring for black content; "+" for HDR. */
export const chip = style([
  glowHost,
  staleHatch,
  {
    position: 'relative',
    display: 'inline-block',
    flex: 'none',
    backgroundColor: glowCore,
    boxShadow: `${vars.shadow.chipBevel}, ${glowChipShadow}`,
    selectors: {
      '&[data-glow-hollow]': {
        backgroundColor: 'transparent',
        boxShadow: vars.shadow.hollowRing,
      },
      '&[data-glow-hdr]::before': {
        content: '"+"',
        position: 'absolute',
        top: '-7px',
        right: '-6px',
        fontFamily: vars.type.mono.family,
        fontSize: vars.type.mono.size.xs,
        lineHeight: 1,
        fontWeight: vars.type.ui.weight.strong,
        color: vars.color.text.primary,
      },
    },
  },
]);

export const shape = styleVariants({
  square: { borderRadius: vars.radius.sm },
  dot: { borderRadius: '50%' },
  /** Full-height bar: stretches to its flex container's cross size (prototype pad / track chips). */
  bar: { width: '4px', alignSelf: 'stretch', minHeight: '12px', borderRadius: '2px' },
});
