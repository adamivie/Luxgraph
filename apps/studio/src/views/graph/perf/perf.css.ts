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

/** The edge (converter glyph) variant: inline after the glyph. */
export const edgePill = style([
  glassFloating,
  {
    display: 'inline-flex',
    alignItems: 'center',
    gap: '4px',
    padding: '0 6px',
    borderRadius: vars.radius.pill,
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.xs,
    color: vars.color.text.secondary,
    whiteSpace: 'nowrap',
    fontVariantNumeric: 'tabular-nums',
  },
]);
