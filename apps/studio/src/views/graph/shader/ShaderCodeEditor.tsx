/**
 * CodeMirror 6 host (07 §8.11; docs/dev/M1c-B3.md §3.2): one `EditorView` per
 * mounted editor, created in an effect and destroyed on unmount; the React
 * tree never re-renders on keystrokes (the doc lives in CodeMirror, changes
 * are reported through `onChange`). Extensions: WGSL language
 * (`wgslLanguage`), black-glass theme and highlight style from tokens,
 * diagnostics (`shaderLint`), completions (`shaderCompletions`), history,
 * search, bracket matching, folding, line numbers, active line, `\n` as the
 * only line separator, `EditorView.contentAttributes` for the accessible name,
 * Escape releases focus (no keyboard trap, 07 §22.1). Read-only through a
 * compartment.
 *
 * Owner: editor agent.
 */

import { type ReactElement } from 'react';

import { type Diagnostic } from '@/gen/proto';

export interface ShaderCodeEditorProps {
  /** Initial text (later changes come from the editor itself or `replaceText`). */
  readonly initialText: string;
  /** Accessible name, e.g. "WGSL source of Ramp". */
  readonly label: string;
  readonly readOnly: boolean;
  /** Engine diagnostics for the current text (spans in UTF-16). */
  readonly diagnostics: readonly Diagnostic[];
  readonly onChange: (text: string) => void;
  /** Ctrl/Cmd+Enter or Ctrl/Cmd+S. */
  readonly onApply: () => void;
  /** Restored selection and scroll. */
  readonly anchor?: number;
  readonly head?: number;
  readonly scrollTop?: number;
  /** Reports selection / scroll for persistence (throttled). */
  readonly onViewState?: (s: { readonly anchor: number; readonly head: number; readonly scrollTop: number }) => void;
  /** Imperative handle: reveal a span, replace the text (template, external change). */
  readonly handleRef?: { current: ShaderEditorHandle | null };
}

export interface ShaderEditorHandle {
  readonly revealSpan: (line: number, col: number, len: number) => void;
  readonly replaceText: (text: string) => void;
  readonly focus: () => void;
}

export function ShaderCodeEditor(props: ShaderCodeEditorProps): ReactElement {
  void props;
  throw new Error('owner: editor agent');
}
