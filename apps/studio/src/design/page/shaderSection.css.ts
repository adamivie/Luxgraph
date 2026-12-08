import { style, styleVariants } from '@vanilla-extract/css';

import { well } from '../recipes.css';
import { vars } from '../tokens.css';

/** The code sample: the editor well with the editor's mono type. */
export const code = style([
  well,
  {
    margin: 0,
    padding: '12px 16px',
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.sm,
    lineHeight: 1.55,
    color: vars.color.syntax.variable,
    whiteSpace: 'pre',
    overflowX: 'auto',
  },
]);

export const squiggle = style({
  textDecorationLine: 'underline',
  textDecorationStyle: 'wavy',
  textDecorationColor: vars.color.state.error,
  textUnderlineOffset: '3px',
});

/** One colour per syntax role (the same tokens the CodeMirror highlight style uses). */
export const ink = styleVariants({
  keyword: { color: vars.color.syntax.keyword },
  type: { color: vars.color.syntax.type },
  attribute: { color: vars.color.syntax.attribute },
  function: { color: vars.color.syntax.function },
  builtin: { color: vars.color.syntax.builtin },
  prelude: { color: vars.color.syntax.prelude },
  number: { color: vars.color.syntax.number },
  string: { color: vars.color.syntax.string },
  comment: { color: vars.color.syntax.comment, fontStyle: 'italic' },
  directive: { color: vars.color.syntax.directive },
  directiveMarker: { color: vars.color.syntax.directiveMarker },
  definition: { color: vars.color.syntax.definition, fontWeight: vars.type.ui.weight.strong },
  variable: { color: vars.color.syntax.variable },
  punctuation: { color: vars.color.syntax.punctuation },
  invalid: { color: vars.color.syntax.invalid },
});

export const roles = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fill, minmax(260px, 1fr))',
  gap: '8px',
  margin: 0,
  padding: 0,
  listStyle: 'none',
});

export const role = style([
  well,
  {
    display: 'grid',
    gridTemplateColumns: '1fr auto',
    alignItems: 'baseline',
    gap: '8px',
    padding: '8px 12px',
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.sm,
  },
]);

export const ratio = style({
  whiteSpace: 'nowrap',
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.xs,
  color: vars.color.text.secondary,
});

export const banners = style({
  display: 'grid',
  gap: '8px',
});
