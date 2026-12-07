import { style } from '@vanilla-extract/css';

import { floatingSolid } from '../recipes.css';
import { vars } from '../tokens.css';

export const tooltip = style([
  floatingSolid,
  {
    position: 'fixed',
    zIndex: vars.z.toast,
    maxWidth: '280px',
    padding: '6px 10px',
    borderRadius: vars.radius.sm,
    fontSize: vars.type.ui.size.sm,
    lineHeight: 1.35,
    color: vars.color.text.primary,
    pointerEvents: 'auto',
  },
]);

export const shortcut = style({
  marginLeft: '8px',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
});
