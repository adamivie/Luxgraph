/**
 * Shared shell primitives built from design tokens and recipes only (07 §7):
 * text fields (inset wells), labels, key caps, list rows, empty states.
 */

import { style } from '@vanilla-extract/css';

import { focusRing, raisedCard, vars, well } from '@/design';

export const textField = style([
  well,
  {
    boxSizing: 'border-box',
    width: '100%',
    minHeight: vars.touch.buildTarget,
    padding: '7px 10px',
    border: `1px solid ${vars.color.border.faint}`,
    color: vars.color.text.primary,
    font: 'inherit',
    fontSize: vars.type.ui.size.md,
    transitionProperty: 'border-color, box-shadow',
    transitionDuration: vars.motion.duration.fast,
    transitionTimingFunction: vars.motion.easing.standard,
    selectors: {
      '&::placeholder': { color: vars.color.text.muted },
      '&:hover': { boxShadow: vars.shadow.wellHover },
      '&:focus-visible': { ...focusRing, borderColor: vars.color.border.hi },
      '&[aria-invalid="true"]': { borderColor: vars.color.state.error },
      '&:disabled': { color: vars.color.text.muted, cursor: 'not-allowed' },
    },
  },
]);

export const monoField = style([
  textField,
  { fontFamily: vars.type.mono.family, fontFeatureSettings: vars.type.mono.features },
]);

// One column as wide as the container: long values (engine paths) truncate instead of widening it.
export const field = style({ display: 'grid', gridTemplateColumns: 'minmax(0, 1fr)', gap: '6px' });

export const fieldLabel = style({
  fontSize: vars.type.ui.size.sm,
  fontWeight: vars.type.ui.weight.medium,
  color: vars.color.text.secondary,
});

export const fieldHint = style({ fontSize: vars.type.ui.size.xs, color: vars.color.text.muted });

export const fieldError = style({ fontSize: vars.type.ui.size.sm, color: vars.color.state.error });

export const sectionTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.strong,
  letterSpacing: '0.08em',
  textTransform: 'uppercase',
  color: vars.color.text.muted,
});

export const kbd = style([
  well,
  {
    display: 'inline-flex',
    alignItems: 'center',
    padding: '1px 6px',
    fontFamily: vars.type.mono.family,
    fontSize: vars.type.mono.size.xs,
    color: vars.color.text.secondary,
    whiteSpace: 'nowrap',
  },
]);

export const mono = style({
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
});

export const muted = style({ color: vars.color.text.muted });

export const secondary = style({ color: vars.color.text.secondary });

export const row = style({ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 });

export const spacer = style({ flex: 1 });

export const truncate = style({ minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' });

/** A row's leading label: keeps its width while a long neighbour (a path) truncates first. */
export const leading = style({ flexShrink: 0, maxWidth: '50%' });

/** A selectable list row on glass (history entries, diagnostics, browser items). */
export const listRow = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  width: '100%',
  minHeight: vars.touch.buildTarget,
  padding: '4px 8px',
  border: '1px solid transparent',
  borderRadius: vars.radius.sm,
  background: 'transparent',
  color: vars.color.text.primary,
  font: 'inherit',
  fontSize: vars.type.ui.size.sm,
  textAlign: 'left',
  cursor: 'pointer',
  transitionProperty: 'background-color, border-color',
  transitionDuration: vars.motion.duration.fast,
  transitionTimingFunction: vars.motion.easing.standard,
  selectors: {
    '&:hover': { backgroundColor: vars.color.glass.fillRaised, borderColor: vars.color.border.faint },
    '&:focus-visible': focusRing,
    '&[aria-selected="true"], &[aria-current="true"]': {
      backgroundColor: vars.color.glass.fillRaised,
      borderColor: vars.color.border.normal,
      boxShadow: vars.shadow.edgeRaised,
    },
    '&[data-dim="true"]': { color: vars.color.text.muted },
  },
});

export const list = style({
  display: 'grid',
  gridTemplateColumns: 'minmax(0, 1fr)',
  gap: '2px',
  margin: 0,
  padding: 0,
  listStyle: 'none',
});

/** Empty state card: what this view is, what you can do now, what arrives next. */
export const emptyState = style({
  display: 'grid',
  alignContent: 'center',
  justifyItems: 'start',
  gap: '12px',
  maxWidth: '560px',
  margin: 'auto',
  padding: '28px 32px',
});

export const emptyCard = style([raisedCard, { display: 'grid', gap: '12px', padding: '24px 28px' }]);

export const emptyTitle = style({
  margin: 0,
  fontSize: vars.type.ui.size.xl,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
  letterSpacing: '-0.01em',
});

export const emptyText = style({
  margin: 0,
  fontSize: vars.type.ui.size.md,
  lineHeight: 1.5,
  color: vars.color.text.secondary,
});

export const factGrid = style({
  display: 'grid',
  gridTemplateColumns: 'repeat(auto-fill, minmax(120px, 1fr))',
  gap: '8px',
  width: '100%',
});

export const fact = style([
  well,
  {
    display: 'grid',
    gap: '2px',
    padding: '8px 10px',
    fontSize: vars.type.ui.size.xs,
    color: vars.color.text.muted,
  },
]);

export const factValue = style({
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.ui.size.lg,
  color: vars.color.text.primary,
});

export const actions = style({ display: 'flex', flexWrap: 'wrap', gap: '8px' });

export const scroll = style({
  minHeight: 0,
  overflow: 'auto',
  scrollbarWidth: 'thin',
  scrollbarColor: `${vars.color.border.hi} transparent`,
});
