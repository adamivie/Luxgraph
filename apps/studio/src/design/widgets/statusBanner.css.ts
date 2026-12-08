import { style, styleVariants } from '@vanilla-extract/css';

import { lowFx, well } from '../recipes.css';
import { vars } from '../tokens.css';

/**
 * Inline status banner (07 §7.3 well + §7.8 glyphs): an inset glass well with
 * a glowing state chip, glyph + title + detail, and actions on the right.
 * The tone tints the left edge; the chip's glow carries the state (never
 * colour alone: the glyph and the words say it too).
 */
export const banner = style([
  well,
  {
    position: 'relative',
    display: 'grid',
    gridTemplateColumns: 'auto minmax(0, 1fr)',
    alignItems: 'start',
    gap: '4px 10px',
    padding: '9px 10px 9px 12px',
    border: `1px solid ${vars.color.border.faint}`,
    borderRadius: vars.radius.md,
    color: vars.color.text.primary,
    fontSize: vars.type.ui.size.sm,
    overflow: 'hidden',
    selectors: {
      '&::before': {
        content: '""',
        position: 'absolute',
        left: 0,
        top: 0,
        bottom: 0,
        width: '3px',
        backgroundColor: 'currentColor',
        opacity: 0.9,
      },
      [lowFx]: { backgroundImage: 'none' },
    },
  },
]);

/** Edge tint per tone (the `::before` stripe uses `currentColor`; text colours stay primary below). */
export const tone = styleVariants({
  error: { selectors: { '&::before': { backgroundColor: vars.color.state.error } } },
  warn: { selectors: { '&::before': { backgroundColor: vars.color.state.warn } } },
  info: { selectors: { '&::before': { backgroundColor: vars.color.state.info } } },
  ok: { selectors: { '&::before': { backgroundColor: vars.color.state.ok } } },
});

export const chip = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  paddingTop: '2px',
});

export const glyph = style({
  fontSize: vars.type.ui.size.md,
  lineHeight: 1,
});

/**
 * The smallest width the text keeps beside the actions. Below it the actions
 * wrap under the text (the title then has the whole row), so a title never
 * breaks one word per line next to a button.
 */
const TEXT_MIN = '18em';

/** Text and actions: one row when they fit, the actions below the text when they do not. */
export const body = style({
  display: 'flex',
  flexWrap: 'wrap',
  alignItems: 'flex-start',
  gap: '6px 10px',
  minWidth: 0,
});

export const text = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '3px',
  flex: `1 1 ${TEXT_MIN}`,
  minWidth: 0,
});

export const title = style({
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
  lineHeight: 1.35,
  // Break between words only (never inside one), and balance the lines.
  overflowWrap: 'break-word',
  textWrap: 'pretty',
});

export const detail = style({
  color: vars.color.text.secondary,
  lineHeight: 1.4,
  overflowWrap: 'anywhere',
});

export const actions = style({
  display: 'flex',
  flex: '0 0 auto',
  gap: '6px',
  alignItems: 'center',
  flexWrap: 'wrap',
  justifyContent: 'flex-end',
  // Right-aligned, on the text's row or on its own row below the text.
  marginInlineStart: 'auto',
  maxWidth: '100%',
});
