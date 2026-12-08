/**
 * CodeMirror chrome in the black-glass language (07 §7, §8.11): transparent
 * editor over the panel's inset well, mono type, accent caret, token
 * selection, gutters with severity glyphs (never colour alone, VD-10),
 * floating-glass tooltips and completion popups. Every value is a design
 * token custom property (`vars`), so low-FX and the CVD palette apply as
 * everywhere else. `EditorView.theme` scopes the rules to the editor and
 * carries them to tooltips mounted outside it.
 */

import { EditorView } from '@codemirror/view';

import { vars } from '@/design';

const floatingSurface = {
  backgroundColor: vars.color.glass.fillStrong,
  border: `1px solid ${vars.color.border.hi}`,
  borderRadius: vars.radius.md,
  boxShadow: `${vars.shadow.edgeFloating}, ${vars.shadow.floating}`,
  color: vars.color.text.primary,
} as const;

const marker = (glyph: string, color: string) =>
  ({
    backgroundImage: 'none',
    width: '1em',
    height: '1em',
    display: 'inline-flex',
    alignItems: 'center',
    justifyContent: 'center',
    '&::before': { content: `"${glyph}"`, color, fontWeight: vars.type.ui.weight.heavy, fontSize: '0.9em' },
  }) as const;

/** The editor theme (dark). */
export const shaderEditorTheme = EditorView.theme(
  {
    // `&` is the theme's scope class, which CodeMirror also puts on the tooltip container it
    // appends to `document.body` (`tooltips({ parent })`): a height there would stretch the
    // page (the whole app scrolled). Only the editor itself fills its well.
    '&.cm-editor': { height: '100%' },
    '&': {
      color: vars.color.syntax.variable,
      backgroundColor: 'transparent',
      fontFamily: vars.type.mono.family,
      fontSize: vars.type.mono.size.md,
    },
    '&.cm-focused': { outline: 'none' },
    '.cm-scroller': {
      fontFamily: vars.type.mono.family,
      fontFeatureSettings: vars.type.mono.features,
      lineHeight: '1.55',
    },
    '.cm-content': { caretColor: vars.color.accent.focus, padding: '6px 0' },
    '.cm-cursor, .cm-dropCursor': { borderLeftColor: vars.color.accent.focus, borderLeftWidth: '2px' },
    '&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection':
      { backgroundColor: vars.color.syntax.selection },
    '.cm-activeLine': { backgroundColor: vars.color.syntax.activeLine },
    '.cm-activeLineGutter': { backgroundColor: vars.color.syntax.activeLine, color: vars.color.text.primary },
    // Opaque: the gutter is sticky, and text scrolled horizontally passes beneath it (a
    // transparent gutter would draw line numbers over the code).
    '.cm-gutters': {
      backgroundColor: vars.color.well.fill,
      color: vars.color.text.muted,
      borderRight: `1px solid ${vars.color.border.faint}`,
    },
    '.cm-lineNumbers .cm-gutterElement': { padding: '0 6px 0 10px', minWidth: '28px' },
    '.cm-foldGutter .cm-gutterElement': { color: vars.color.text.muted, cursor: 'pointer' },
    '.cm-foldPlaceholder': {
      backgroundColor: vars.color.glass.fillRaised,
      border: `1px solid ${vars.color.border.normal}`,
      color: vars.color.text.secondary,
      borderRadius: vars.radius.xs,
    },
    '.cm-matchingBracket, &.cm-focused .cm-matchingBracket': {
      backgroundColor: vars.color.syntax.matchingBracket,
      outline: `1px solid ${vars.color.border.hi}`,
    },
    '.cm-nonmatchingBracket': { color: vars.color.state.error },
    '.cm-searchMatch': {
      backgroundColor: vars.color.syntax.searchMatch,
      outline: `1px solid ${vars.color.state.warn}`,
    },
    '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: vars.color.syntax.selection },
    '.cm-selectionMatch': { backgroundColor: vars.color.syntax.matchingBracket },
    // Lint: wavy underlines by severity; the gutter shows glyphs (✕ ▲ ℹ), not colour alone.
    '.cm-lintRange-error': {
      backgroundImage: 'none',
      textDecorationLine: 'underline',
      textDecorationStyle: 'wavy',
      textDecorationColor: vars.color.state.error,
      textDecorationSkipInk: 'none',
    },
    '.cm-lintRange-warning': {
      backgroundImage: 'none',
      textDecorationLine: 'underline',
      textDecorationStyle: 'wavy',
      textDecorationColor: vars.color.state.warn,
      textDecorationSkipInk: 'none',
    },
    '.cm-lintRange-info, .cm-lintRange-hint': {
      backgroundImage: 'none',
      textDecorationLine: 'underline',
      textDecorationStyle: 'dotted',
      textDecorationColor: vars.color.state.info,
    },
    '.cm-lintPoint::after': { borderBottomColor: vars.color.state.error },
    '.cm-lintPoint-warning::after': { borderBottomColor: vars.color.state.warn },
    '.cm-lintPoint-info::after': { borderBottomColor: vars.color.state.info },
    '.cm-gutter-lint': { width: '1.3em' },
    '.cm-gutter-lint .cm-gutterElement': { padding: '0 2px' },
    '.cm-lint-marker-error': marker('✕', vars.color.state.error),
    '.cm-lint-marker-warning': marker('▲', vars.color.state.warn),
    '.cm-lint-marker-info': marker('ℹ', vars.color.state.info),
    // Tooltips and popups: floating glass (no own blur: they are small and short-lived, 07 §7.2).
    '.cm-tooltip': { ...floatingSurface, overflow: 'hidden' },
    '.cm-tooltip.cm-tooltip-hover, .cm-tooltip-lint': { padding: 0, maxWidth: '520px' },
    '.cm-diagnostic': {
      padding: '6px 10px',
      borderLeft: `3px solid ${vars.color.state.error}`,
      fontFamily: vars.type.ui.family,
      fontSize: vars.type.ui.size.sm,
      lineHeight: '1.4',
      whiteSpace: 'pre-wrap',
    },
    '.cm-diagnostic-error': { borderLeftColor: vars.color.state.error },
    '.cm-diagnostic-warning': { borderLeftColor: vars.color.state.warn },
    '.cm-diagnostic-info, .cm-diagnostic-hint': { borderLeftColor: vars.color.state.info },
    '.cm-diagnosticSource': {
      fontFamily: vars.type.mono.family,
      fontSize: vars.type.mono.size.sm,
      color: vars.color.text.secondary,
      opacity: 1,
    },
    '.cm-tooltip-autocomplete': { padding: '4px' },
    '.cm-tooltip-autocomplete > ul': { fontFamily: vars.type.mono.family, fontSize: vars.type.mono.size.md },
    '.cm-tooltip-autocomplete > ul > li': { padding: '2px 8px', borderRadius: vars.radius.sm },
    '.cm-tooltip-autocomplete > ul > li[aria-selected]': {
      backgroundColor: vars.color.glass.fillRaised,
      color: vars.color.text.primary,
      borderLeft: `2px solid ${vars.color.accent.ui}`,
      paddingLeft: '6px',
    },
    '.cm-completionDetail': { color: vars.color.text.muted, fontStyle: 'normal', marginLeft: '10px' },
    '.cm-completionMatchedText': {
      textDecoration: 'none',
      color: vars.color.accent.focus,
      fontWeight: vars.type.ui.weight.strong,
    },
    '.cm-completionInfo': {
      ...floatingSurface,
      padding: '6px 10px',
      fontFamily: vars.type.ui.family,
      fontSize: vars.type.ui.size.sm,
    },
    // Search panel on raised glass.
    '.cm-panels': { backgroundColor: vars.color.glass.fillStrong, color: vars.color.text.primary },
    '.cm-panels.cm-panels-bottom': { borderTop: `1px solid ${vars.color.border.normal}` },
    '.cm-panels.cm-panels-top': { borderBottom: `1px solid ${vars.color.border.normal}` },
    '.cm-search': { fontFamily: vars.type.ui.family, fontSize: vars.type.ui.size.sm, padding: '6px 8px' },
    '.cm-textfield': {
      backgroundColor: vars.color.well.fill,
      border: `1px solid ${vars.color.border.normal}`,
      borderRadius: vars.radius.sm,
      color: vars.color.text.primary,
      padding: '2px 6px',
    },
    '.cm-button': {
      backgroundImage: 'none',
      backgroundColor: vars.color.glass.fillRaised,
      border: `1px solid ${vars.color.border.normal}`,
      borderRadius: vars.radius.sm,
      color: vars.color.text.primary,
    },
    '.cm-panel button[name=close]': { color: vars.color.text.secondary },
  },
  { dark: true },
);
