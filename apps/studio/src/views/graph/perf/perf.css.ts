/**
 * Perf overlay styles (07 §8.8 R9): a floating glass pill above the node
 * header (heat on its edge + LED), tokens only.
 *
 * Owner: nodeeditor (M1c-C1).
 */

import { style, styleVariants } from '@vanilla-extract/css';

import { glassFloating, vars } from '@/design';

const pillBase = style([
  glassFloating,
  {
    position: 'absolute',
    left: '8px',
    top: '-22px',
    zIndex: 1,
    display: 'inline-flex',
    alignItems: 'center',
    gap: '5px',
    maxWidth: 'calc(100% - 16px)',
    padding: '1px 7px',
    borderRadius: vars.radius.pill,
    borderWidth: '1px',
    borderStyle: 'solid',
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.xs,
    color: vars.color.text.primary,
    whiteSpace: 'nowrap',
    pointerEvents: 'auto',
    fontVariantNumeric: 'tabular-nums',
  },
]);

export const pill = styleVariants({
  cool: [pillBase, { borderColor: vars.color.state.ok }],
  warm: [pillBase, { borderColor: vars.color.state.warn }],
  hot: [pillBase, { borderColor: vars.color.state.error }],
});

export const gpuNote = style({ color: vars.color.text.muted });

/** The node preview is stalled (01-10). */
export const stallNote = style({ color: vars.color.state.warn });

/**
 * The edge variant (C1 §6.8): a smaller pill right of a converter glyph
 * (positioned at the glyph's curve midpoint like the glyph, shifted past it),
 * heat on its border.
 */
const edgePillBase = style([
  glassFloating,
  {
    position: 'absolute',
    left: 0,
    top: 0,
    marginLeft: '16px',
    marginTop: '-9px',
    height: '18px',
    display: 'inline-flex',
    alignItems: 'center',
    gap: '4px',
    padding: '0 6px',
    borderRadius: vars.radius.pill,
    borderWidth: '1px',
    borderStyle: 'solid',
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.xs,
    color: vars.color.text.secondary,
    whiteSpace: 'nowrap',
    pointerEvents: 'auto',
    fontVariantNumeric: 'tabular-nums',
  },
]);

export const edgePill = styleVariants({
  cool: [edgePillBase, { borderColor: vars.color.state.ok }],
  warm: [edgePillBase, { borderColor: vars.color.state.warn }],
  hot: [edgePillBase, { borderColor: vars.color.state.error }],
});
