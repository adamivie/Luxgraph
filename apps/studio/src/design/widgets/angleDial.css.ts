import { style } from '@vanilla-extract/css';

import { vars } from '../tokens.css';

/** The dial follows the pointer around its centre (not a vertical drag like the knob). */
export const control = style({ cursor: 'grab', selectors: { '[data-dragging] > &': { cursor: 'grabbing' } } });

export const tick = style({ stroke: vars.color.text.muted, strokeWidth: 1.5, strokeLinecap: 'round' });
