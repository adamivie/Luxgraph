import { style } from '@vanilla-extract/css';

import { focusRing, glassFloating, well } from '../recipes.css';
import { vars } from '../tokens.css';

export const root = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
  minWidth: 0,
});

/** Shallow well holding the chips and the input (07 §9.3 tags). */
export const field = style([
  well,
  {
    display: 'flex',
    flexWrap: 'wrap',
    alignItems: 'center',
    gap: '4px',
    minHeight: vars.touch.buildTarget,
    padding: '2px 4px',
    cursor: 'text',
    selectors: {
      '&:focus-within': focusRing,
      '&[data-invalid]': { outline: `1px solid ${vars.color.state.error}`, outlineOffset: 0 },
      '&[data-disabled]': { opacity: 0.4, cursor: 'not-allowed' },
    },
  },
]);

/** The chip list flows inside the field (`display: contents`, list semantics kept by `role="list"`). */
export const chips = style({
  display: 'contents',
  margin: 0,
  padding: 0,
  listStyle: 'none',
});

/** Removable raised chip. */
export const chip = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '2px',
  height: '20px',
  padding: '0 2px 0 7px',
  border: `1px solid ${vars.color.border.normal}`,
  borderRadius: vars.radius.pill,
  backgroundColor: vars.color.glass.fillRaised,
  backgroundImage: vars.bevel.convex,
  boxShadow: vars.shadow.edgeRaised,
  color: vars.color.text.primary,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  whiteSpace: 'nowrap',
});

export const remove = style({
  display: 'inline-grid',
  placeItems: 'center',
  width: '16px',
  height: '16px',
  padding: 0,
  border: 'none',
  borderRadius: vars.radius.pill,
  background: 'transparent',
  color: vars.color.text.secondary,
  font: 'inherit',
  fontSize: vars.type.ui.size.xs,
  cursor: 'pointer',
  selectors: {
    '&:hover': { color: vars.color.text.primary, backgroundColor: vars.color.border.normal },
    '&:focus-visible': focusRing,
  },
});

export const input = style({
  flex: '1 1 64px',
  minWidth: '64px',
  height: '20px',
  padding: '0 4px',
  border: 'none',
  background: 'transparent',
  color: vars.color.text.primary,
  fontFamily: vars.type.mono.family,
  fontSize: vars.type.mono.size.sm,
  outline: 'none',
  selectors: {
    '&::placeholder': { color: vars.color.text.muted },
  },
});

export const error = style({
  margin: 0,
  color: vars.color.state.error,
  fontSize: vars.type.ui.size.xs,
});

export const suggestions = style([
  glassFloating,
  {
    position: 'fixed',
    margin: 0,
    padding: '4px',
    listStyle: 'none',
    minWidth: '140px',
    maxHeight: '220px',
    overflowY: 'auto',
    borderRadius: vars.radius.md,
  },
]);
