/**
 * Black-glass styling of the WGSL code editor panel (07 §7, §8.11): the
 * toolbar on raised glass, the editor in an inset well (elevation −1), the
 * problems list, the expanded overlay on floating glass, and the syntax
 * classes the highlight style maps tags to. Colours, shadows and filters only
 * from tokens; CodeMirror's own chrome is themed in `editorTheme.ts` from the
 * same custom properties.
 */

import { style, styleVariants } from '@vanilla-extract/css';

import { focusRing, glassFloating, lowFx, raisedCard, reducedMotionSetting, vars, well } from '@/design';

const mono = {
  fontFamily: vars.type.mono.family,
  fontFeatureSettings: vars.type.mono.features,
  fontSize: vars.type.mono.size.md,
} as const;

// ------------------------------------------------------------------ panel

export const panel = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '8px',
  minWidth: 0,
});

export const toolbar = style([
  raisedCard,
  {
    display: 'flex',
    flexWrap: 'wrap',
    alignItems: 'center',
    gap: '6px',
    padding: '6px 8px',
  },
]);

export const toolbarSpacer = style({ flex: '1 1 auto' });

export const flavourChip = style({
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  height: '22px',
  padding: '0 8px 0 6px',
  borderRadius: vars.radius.pill,
  border: `1px solid ${vars.color.border.faint}`,
  backgroundColor: vars.color.glass.fillSunken,
  color: vars.color.text.primary,
  fontSize: vars.type.ui.size.xs,
  fontWeight: vars.type.ui.weight.medium,
  letterSpacing: '0.02em',
  textTransform: 'uppercase',
  selectors: { [lowFx]: { backgroundColor: vars.color.well.fill } },
});

export const applyState = style({
  ...mono,
  fontSize: vars.type.mono.size.sm,
  color: vars.color.text.secondary,
  display: 'inline-flex',
  alignItems: 'center',
  gap: '6px',
  whiteSpace: 'nowrap',
});

export const reason = style({
  margin: 0,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
  lineHeight: 1.4,
});

export const hint = style({
  margin: 0,
  fontSize: vars.type.ui.size.xs,
  color: vars.color.text.muted,
  lineHeight: 1.4,
});

export const kbd = style({
  ...mono,
  fontSize: vars.type.mono.size.xs,
  padding: '0 4px',
  borderRadius: vars.radius.xs,
  border: `1px solid ${vars.color.border.normal}`,
  color: vars.color.text.secondary,
});

// ------------------------------------------------------------------ editor well

/** The inset well hosting CodeMirror (elevation −1). */
export const editorWell = style([
  well,
  {
    position: 'relative',
    display: 'flex',
    flexDirection: 'column',
    minHeight: '180px',
    height: '340px',
    resize: 'vertical',
    overflow: 'hidden',
    border: `1px solid ${vars.color.border.faint}`,
    borderRadius: vars.radius.md,
    selectors: {
      '&:focus-within': { borderColor: vars.color.border.hi },
      '&[data-readonly]': { opacity: 0.92 },
      [lowFx]: { backgroundImage: 'none' },
    },
  },
]);

/** Placeholder shown while the editor chunk loads (same size, no layout jump). */
export const editorLoading = style({
  ...mono,
  padding: '12px',
  color: vars.color.text.muted,
});

/** The element CodeMirror mounts into (fills the well). */
export const editorHost = style({
  flex: '1 1 auto',
  minHeight: 0,
  display: 'flex',
  flexDirection: 'column',
});

// ------------------------------------------------------------------ expanded overlay

export const overlayBackdrop = style({
  position: 'fixed',
  inset: 0,
  zIndex: vars.z.floating,
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'center',
  padding: '4vh 4vw',
  backgroundColor: vars.color.well.edgeShade,
});

export const overlay = style([
  glassFloating,
  {
    display: 'flex',
    flexDirection: 'column',
    gap: '8px',
    width: 'min(1200px, 100%)',
    height: '100%',
    padding: '10px',
    selectors: {
      [reducedMotionSetting]: { animationDuration: '0ms' },
    },
  },
]);

export const overlayHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  fontSize: vars.type.ui.size.md,
  fontWeight: vars.type.ui.weight.strong,
  color: vars.color.text.primary,
});

export const overlayWell = style([
  well,
  {
    flex: '1 1 auto',
    minHeight: 0,
    display: 'flex',
    flexDirection: 'column',
    overflow: 'hidden',
    border: `1px solid ${vars.color.border.faint}`,
    borderRadius: vars.radius.md,
  },
]);

// ------------------------------------------------------------------ problems

export const problems = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
});

export const problemsHeader = style({
  display: 'flex',
  alignItems: 'center',
  gap: '8px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.secondary,
});

export const problemsToggle = style({
  appearance: 'none',
  border: 'none',
  background: 'none',
  padding: '2px 4px',
  margin: 0,
  font: 'inherit',
  color: vars.color.text.primary,
  fontWeight: vars.type.ui.weight.medium,
  cursor: 'pointer',
  borderRadius: vars.radius.xs,
  selectors: { '&:focus-visible': focusRing },
});

export const problemList = style([
  well,
  {
    listStyle: 'none',
    margin: 0,
    padding: '4px',
    display: 'flex',
    flexDirection: 'column',
    gap: '2px',
    maxHeight: '180px',
    overflowY: 'auto',
    border: `1px solid ${vars.color.border.faint}`,
    borderRadius: vars.radius.md,
  },
]);

export const problem = style({
  display: 'grid',
  gridTemplateColumns: 'auto auto auto minmax(0, 1fr)',
  alignItems: 'baseline',
  gap: '8px',
  padding: '4px 6px',
  borderRadius: vars.radius.sm,
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.primary,
  cursor: 'pointer',
  selectors: {
    '&:hover': { backgroundColor: vars.color.glass.fillRaised },
    '&[aria-selected="true"]': { backgroundColor: vars.color.glass.fillRaised },
    '&:focus-visible': { ...focusRing, outlineOffset: '-2px' },
  },
});

export const problemGlyph = styleVariants({
  Error: { color: vars.color.state.error, fontWeight: vars.type.ui.weight.heavy },
  Warning: { color: vars.color.state.warn, fontWeight: vars.type.ui.weight.heavy },
  Info: { color: vars.color.state.info, fontWeight: vars.type.ui.weight.heavy },
});

export const problemCode = style({ ...mono, fontSize: vars.type.mono.size.sm, color: vars.color.text.secondary });

export const problemAt = style({ ...mono, fontSize: vars.type.mono.size.sm, color: vars.color.text.muted });

/** The message gets its own line under severity, code and position (readable in the narrow inspector). */
export const problemMessage = style({ gridColumn: '2 / -1', overflowWrap: 'anywhere', lineHeight: 1.4 });

export const problemsEmpty = style({
  margin: 0,
  padding: '6px 8px',
  fontSize: vars.type.ui.size.sm,
  color: vars.color.text.muted,
});

// ------------------------------------------------------------------ syntax (HighlightStyle classes)

export const syntax = styleVariants({
  keyword: { color: vars.color.syntax.keyword, fontWeight: vars.type.ui.weight.medium },
  type: { color: vars.color.syntax.type },
  attribute: { color: vars.color.syntax.attribute },
  function: { color: vars.color.syntax.function },
  builtin: { color: vars.color.syntax.builtin },
  prelude: { color: vars.color.syntax.prelude },
  number: { color: vars.color.syntax.number },
  string: { color: vars.color.syntax.string },
  comment: { color: vars.color.syntax.comment, fontStyle: 'italic' },
  directive: { color: vars.color.syntax.directive, fontWeight: vars.type.ui.weight.strong },
  directiveMarker: { color: vars.color.syntax.directiveMarker },
  definition: { color: vars.color.syntax.definition, fontWeight: vars.type.ui.weight.strong },
  variable: { color: vars.color.syntax.variable },
  punctuation: { color: vars.color.syntax.punctuation },
  invalid: {
    color: vars.color.syntax.invalid,
    textDecorationLine: 'underline',
    textDecorationStyle: 'wavy',
    textDecorationColor: vars.color.syntax.invalid,
  },
});
