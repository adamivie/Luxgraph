import { style } from '@vanilla-extract/css';

import { well } from '../recipes.css';
import { vars } from '../tokens.css';

export const root = style([
  well,
  {
    position: 'relative',
    display: 'inline-block',
    flex: 'none',
    padding: '2px',
    borderRadius: vars.radius.xs,
    selectors: {
      '&[data-limiting]': { outline: `1px solid ${vars.color.state.warn}`, outlineOffset: '1px' },
      // Stale data (07 §7.4): frozen bar under the hatch texture.
      '&[data-stale]::after': {
        content: '""',
        position: 'absolute',
        inset: 0,
        borderRadius: 'inherit',
        backgroundImage: vars.texture.hatch,
        pointerEvents: 'none',
      },
    },
  },
]);

export const canvas = style({
  display: 'block',
  width: '100%',
  height: '100%',
});

/** "LIM" flag shown while limiting (07 §7.3 meter state; text, not colour alone). */
export const limiting = style({
  position: 'absolute',
  top: '-14px',
  left: '50%',
  transform: 'translateX(-50%)',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  lineHeight: 1,
  color: vars.color.state.warn,
  whiteSpace: 'nowrap',
});
