/**
 * Types shared by the code editor (lazy chunk) and the panel (main chunk):
 * importing them never loads CodeMirror.
 */

/** Selection, scroll and folds of an editor (persisted per node). */
export interface ShaderViewState {
  readonly anchor: number;
  readonly head: number;
  readonly scrollTop: number;
  readonly folds: readonly (readonly [number, number])[];
}

export interface ShaderEditorHandle {
  readonly revealSpan: (line: number, col: number, len: number) => void;
  readonly replaceText: (text: string) => void;
  readonly focus: () => void;
  readonly text: () => string;
}
