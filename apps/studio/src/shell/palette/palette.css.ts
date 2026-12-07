import { style } from '@vanilla-extract/css';

import { glassFloating, vars, well } from '@/design';

export const scrim = style({
  position: 'fixed',
  inset: 0,
  zIndex: vars.z.floating,
  display: 'grid',
  placeItems: 'start center',
  paddingTop: '10vh',
  backgroundImage: vars.texture.vignette,
});

export const panel = style([
  glassFloating,
  {
    boxSizing: 'border-box',
    display: 'grid',
    gridTemplateRows: 'auto minmax(0, 1fr) auto',
    width: 'min(640px, calc(100vw - 32px))',
    maxHeight: '64vh',
    overflow: 'hidden',
  },
]);

export const inputRow = style({
  display: 'flex',
  alignItems: 'center',
  gap: '10px',
  padding: '12px 14px',
  borderBottom: `1px solid ${vars.color.border.faint}`,
});

export const glyph = style({ color: vars.color.text.muted, fontSize: vars.type.ui.size.lg });

export const input = style({
  flex: 1,
  minWidth: 0,
  border: 'none',
  outline: 'none',
  background: 'none',
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.lg,
  selectors: { '&::placeholder': { color: vars.color.text.muted } },
});

export const listbox = style({
  margin: 0,
  padding: '6px',
  listStyle: 'none',
  overflowY: 'auto',
  scrollbarWidth: 'thin',
});

export const option = style({
  display: 'grid',
  gridTemplateColumns: '22px minmax(0, 1fr) auto',
  alignItems: 'center',
  columnGap: '10px',
  minHeight: '36px',
  padding: '5px 10px',
  borderRadius: vars.radius.md,
  border: '1px solid transparent',
  cursor: 'pointer',
  color: vars.color.text.primary,
  selectors: {
    '&[aria-selected="true"]': {
      backgroundColor: vars.color.glass.fillRaised,
      borderColor: vars.color.border.normal,
      boxShadow: `${vars.shadow.edgeRaised}, ${vars.shadow.raised}`,
    },
    '&[aria-disabled="true"]': { color: vars.color.text.muted, cursor: 'default' },
  },
});

export const kindGlyph = style([
  well,
  {
    display: 'grid',
    placeItems: 'center',
    width: '22px',
    height: '22px',
    fontSize: vars.type.mono.size.xs,
    fontFamily: vars.type.mono.family,
    color: vars.color.text.secondary,
  },
]);

export const label = style({
  minWidth: 0,
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  fontSize: vars.type.ui.size.md,
});

export const breadcrumb = style({
  display: 'block',
  overflow: 'hidden',
  textOverflow: 'ellipsis',
  whiteSpace: 'nowrap',
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
});

export const mark = style({
  background: 'none',
  color: vars.color.accent.focus,
  fontWeight: vars.type.ui.weight.strong,
});

export const hint = style({
  display: 'flex',
  flexWrap: 'wrap',
  gap: '12px',
  padding: '8px 14px',
  borderTop: `1px solid ${vars.color.border.faint}`,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
});

export const empty = style({ padding: '18px 14px', color: vars.color.text.muted, fontSize: vars.type.ui.size.sm });
