/**
 * CodeMirror 6 host (07 §8.11; docs/dev/M1c-B3.md §3.2): one `EditorView` per
 * mounted editor, created in an effect and destroyed on unmount; the React
 * tree never re-renders on keystrokes (the doc lives in CodeMirror, changes
 * are reported through `onChange`). Extensions: WGSL language
 * (`wgslLanguage`), black-glass theme and highlight style from tokens,
 * diagnostics (`shaderLint`), completions (`shaderCompletions`), history,
 * search, bracket matching, folding, line numbers, active line, `\n` as the
 * only line separator, `EditorView.contentAttributes` for the accessible name,
 * Escape twice releases focus (no keyboard trap, 07 §22.1). Read-only through
 * a compartment. The view's DOM can be moved into another container
 * (`mount`, the expanded editor) without losing history or selection.
 */

import { closeBrackets, closeBracketsKeymap, completionKeymap } from '@codemirror/autocomplete';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import {
  bracketMatching,
  foldedRanges,
  foldEffect,
  foldGutter,
  foldKeymap,
  indentOnInput,
  indentUnit,
} from '@codemirror/language';
import { setDiagnostics } from '@codemirror/lint';
import { highlightSelectionMatches, searchKeymap } from '@codemirror/search';
import { Compartment, EditorSelection, EditorState, type Extension, Prec, Transaction } from '@codemirror/state';
import {
  drawSelection,
  dropCursor,
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  highlightSpecialChars,
  keymap,
  lineNumbers,
  tooltips,
} from '@codemirror/view';
import { type ReactElement, useEffect, useLayoutEffect, useRef } from 'react';

import { type Diagnostic } from '@/gen/proto';
import { LineIndex, spanToRange } from '@/model';

import { shaderEditorTheme } from './editorTheme';
import * as css from './shaderEditor.css';
import { shaderCompletions } from './shaderCompletions';
import { shaderLint, toCmDiagnostics } from './shaderLint';
import { wgsl } from './wgslLanguage';

/** Two Escapes within this window release focus from the editor. */
export const ESCAPE_RELEASE_MS = 1200;

/** Selection, scroll and folds of an editor (persisted per node). */
export interface ShaderViewState {
  readonly anchor: number;
  readonly head: number;
  readonly scrollTop: number;
  readonly folds: readonly (readonly [number, number])[];
}

export interface ShaderCodeEditorProps {
  /** Initial text (later changes come from the editor itself or `replaceText`). */
  readonly initialText: string;
  /** Accessible name, e.g. "WGSL source of Ramp". */
  readonly label: string;
  readonly readOnly: boolean;
  /** Engine diagnostics (spans in UTF-16) of the text `diagnosticsSource`. */
  readonly diagnostics: readonly Diagnostic[];
  /**
   * The text `diagnostics` belong to: they are pushed only while the editor
   * shows exactly that text (pushed ones are mapped through later edits until
   * the next reflect answers). Null pushes them as they are.
   */
  readonly diagnosticsSource?: string | null;
  readonly onChange: (text: string) => void;
  /** Ctrl/Cmd+Enter or Ctrl/Cmd+S. */
  readonly onApply: () => void;
  /** Restored selection, scroll and folds. */
  readonly anchor?: number;
  readonly head?: number;
  readonly scrollTop?: number;
  readonly folds?: readonly (readonly [number, number])[];
  /** Reports selection / scroll / folds for persistence (the caller throttles). */
  readonly onViewState?: (s: ShaderViewState) => void;
  /** Escape twice: focus leaves the editor (the caller focuses the next control). */
  readonly onRelease?: () => void;
  /** Id of the element describing the editor's keys. */
  readonly describedBy?: string;
  /** Container the editor is shown in instead of its own host (the expanded editor). */
  readonly mount?: HTMLElement | null;
  /** Imperative handle: reveal a span, replace the text (template, external change). */
  readonly handleRef?: { current: ShaderEditorHandle | null };
  /** The view exists and `handleRef` is set. */
  readonly onReady?: () => void;
}

export interface ShaderEditorHandle {
  readonly revealSpan: (line: number, col: number, len: number) => void;
  readonly replaceText: (text: string) => void;
  readonly focus: () => void;
  readonly text: () => string;
}

/** The smallest single change turning `a` into `b` (common prefix / suffix kept, so selections map). */
export function minimalChange(a: string, b: string): { from: number; to: number; insert: string } | null {
  if (a === b) return null;
  let start = 0;
  const max = Math.min(a.length, b.length);
  while (start < max && a.charCodeAt(start) === b.charCodeAt(start)) start += 1;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a.charCodeAt(endA - 1) === b.charCodeAt(endB - 1)) {
    endA -= 1;
    endB -= 1;
  }
  return { from: start, to: endA, insert: b.slice(start, endB) };
}

function contentAttrs(label: string, readOnly: boolean, describedBy: string | undefined): Extension {
  return EditorView.contentAttributes.of({
    'aria-label': label,
    'aria-multiline': 'true',
    ...(readOnly ? { 'aria-readonly': 'true' } : {}),
    ...(describedBy === undefined ? {} : { 'aria-describedby': describedBy }),
    spellcheck: 'false',
    autocapitalize: 'off',
    autocorrect: 'off',
    translate: 'no',
  });
}

function foldsOf(state: EditorState): (readonly [number, number])[] {
  const out: (readonly [number, number])[] = [];
  foldedRanges(state).between(0, state.doc.length, (from, to) => {
    out.push([from, to]);
  });
  return out;
}

export function ShaderCodeEditor(props: ShaderCodeEditorProps): ReactElement {
  const host = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const latest = useRef(props);
  useLayoutEffect(() => {
    latest.current = props;
  });
  const readOnlyC = useRef(new Compartment());
  const attrsC = useRef(new Compartment());

  // Create the view once; props are read through `latest`.
  useEffect(() => {
    const el = host.current;
    if (el === null) return;
    const p = latest.current;
    let lastEscape = 0;
    const report = (view: EditorView): void => {
      const sel = view.state.selection.main;
      latest.current.onViewState?.({
        anchor: sel.anchor,
        head: sel.head,
        scrollTop: view.scrollDOM.scrollTop,
        folds: foldsOf(view.state),
      });
    };
    const len = p.initialText.length;
    const anchor = Math.min(p.anchor ?? 0, len);
    const head = Math.min(p.head ?? anchor, len);
    const state = EditorState.create({
      doc: p.initialText,
      selection: EditorSelection.single(anchor, head),
      extensions: [
        EditorState.lineSeparator.of('\n'),
        EditorState.tabSize.of(4),
        indentUnit.of('    '),
        EditorState.allowMultipleSelections.of(true),
        lineNumbers(),
        highlightActiveLineGutter(),
        foldGutter(),
        highlightSpecialChars(),
        history(),
        drawSelection(),
        dropCursor(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        highlightActiveLine(),
        highlightSelectionMatches(),
        tooltips({ parent: document.body }),
        wgsl(),
        shaderLint(),
        shaderCompletions(),
        shaderEditorTheme,
        readOnlyC.current.of(EditorState.readOnly.of(p.readOnly)),
        attrsC.current.of(contentAttrs(p.label, p.readOnly, p.describedBy)),
        Prec.high(
          keymap.of([
            {
              key: 'Mod-Enter',
              run: () => {
                latest.current.onApply();
                return true;
              },
              preventDefault: true,
            },
            {
              key: 'Mod-s',
              run: () => {
                latest.current.onApply();
                return true;
              },
              preventDefault: true,
            },
            {
              key: 'Escape',
              run: (view) => {
                const now = Date.now();
                if (now - lastEscape <= ESCAPE_RELEASE_MS) {
                  lastEscape = 0;
                  view.contentDOM.blur();
                  latest.current.onRelease?.();
                  return true;
                }
                lastEscape = now;
                // First Escape: let selection simplification run.
                return false;
              },
            },
          ]),
        ),
        keymap.of([
          ...closeBracketsKeymap,
          ...defaultKeymap,
          ...searchKeymap,
          ...historyKeymap,
          ...foldKeymap,
          ...completionKeymap,
          indentWithTab,
        ]),
        EditorView.updateListener.of((u) => {
          if (u.docChanged) latest.current.onChange(u.state.doc.toString());
          const folded = u.transactions.some((t) => t.effects.length > 0);
          if (u.selectionSet || u.docChanged || folded) report(u.view);
        }),
        EditorView.domEventHandlers({
          keydown: (e) => {
            if (e.key !== 'Escape') lastEscape = 0;
            return false;
          },
        }),
      ],
    });
    const view = new EditorView({ state, parent: el });
    viewRef.current = view;
    const folds = (p.folds ?? []).filter(([a, b]) => b <= len && a < b);
    if (folds.length > 0) view.dispatch({ effects: folds.map(([from, to]) => foldEffect.of({ from, to })) });
    if (p.diagnostics.length > 0 && (p.diagnosticsSource ?? p.initialText) === p.initialText)
      view.dispatch(setDiagnostics(view.state, toCmDiagnostics(new LineIndex(p.initialText), p.diagnostics)));
    const scrollTop = p.scrollTop ?? 0;
    if (scrollTop > 0)
      view.requestMeasure({
        read: () => null,
        write: () => {
          view.scrollDOM.scrollTop = scrollTop;
        },
      });
    let scrollTimer: ReturnType<typeof setTimeout> | null = null;
    const onScroll = (): void => {
      if (scrollTimer !== null) return;
      scrollTimer = setTimeout(() => {
        scrollTimer = null;
        report(view);
      }, 100);
    };
    view.scrollDOM.addEventListener('scroll', onScroll, { passive: true });
    if (p.handleRef !== undefined) {
      p.handleRef.current = {
        revealSpan: (line, col, length) => {
          const range = spanToRange(new LineIndex(view.state.doc.toString()), { line, col, len: length });
          view.dispatch({
            selection: EditorSelection.single(range.from, range.to),
            effects: EditorView.scrollIntoView(range.from, { y: 'center' }),
          });
          view.focus();
        },
        replaceText: (text) => {
          const change = minimalChange(view.state.doc.toString(), text);
          if (change === null) return;
          view.dispatch({ changes: change, annotations: Transaction.addToHistory.of(false) });
        },
        focus: () => {
          view.focus();
        },
        text: () => view.state.doc.toString(),
      };
    }
    p.onReady?.();
    return () => {
      view.scrollDOM.removeEventListener('scroll', onScroll);
      if (scrollTimer !== null) clearTimeout(scrollTimer);
      if (p.handleRef !== undefined && p.handleRef.current !== null) p.handleRef.current = null;
      view.destroy();
      viewRef.current = null;
    };
  }, []);

  // Read-only and accessible name follow the props.
  useEffect(() => {
    viewRef.current?.dispatch({
      effects: [
        readOnlyC.current.reconfigure(EditorState.readOnly.of(props.readOnly)),
        attrsC.current.reconfigure(contentAttrs(props.label, props.readOnly, props.describedBy)),
      ],
    });
  }, [props.readOnly, props.label, props.describedBy]);

  // Diagnostics of exactly the shown text.
  const { diagnostics, diagnosticsSource } = props;
  useEffect(() => {
    const view = viewRef.current;
    if (view === null) return;
    const text = view.state.doc.toString();
    if (diagnosticsSource !== undefined && diagnosticsSource !== null && diagnosticsSource !== text) return;
    view.dispatch(setDiagnostics(view.state, toCmDiagnostics(new LineIndex(text), diagnostics)));
  }, [diagnostics, diagnosticsSource]);

  // The expanded editor: move the view's DOM (history and selection stay).
  const { mount } = props;
  useEffect(() => {
    const view = viewRef.current;
    const home = host.current;
    if (view === null || home === null) return;
    const target = mount ?? home;
    if (view.dom.parentElement !== target) target.appendChild(view.dom);
    view.requestMeasure();
    return () => {
      if (view.dom.parentElement !== home) home.appendChild(view.dom);
    };
  }, [mount]);

  return <div ref={host} className={css.editorHost} data-testid="shader-code-editor" />;
}
