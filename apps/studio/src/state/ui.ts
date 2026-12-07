import { type StateCreator } from 'zustand/vanilla';

/** Workspace modes (07 §6.2), in tab order; `show` is entered with Ctrl+6 / F11. */
export const WORKSPACE_MODES = ['stage', 'content', 'perform', 'arrange', 'output', 'show'] as const;
export type WorkspaceMode = (typeof WORKSPACE_MODES)[number];

export function isWorkspaceMode(value: unknown): value is WorkspaceMode {
  return typeof value === 'string' && (WORKSPACE_MODES as readonly string[]).includes(value);
}

/**
 * Local-only UI state (07 §4.3 `ui`): never sent to the engine. Switching modes
 * never changes engine state (07 §6.2).
 */
export interface UiSlice {
  readonly ui: {
    readonly mode: WorkspaceMode;
  };
  readonly setMode: (mode: WorkspaceMode) => void;
}

export const createUiSlice: StateCreator<UiSlice, [], [], UiSlice> = (set) => ({
  ui: { mode: 'stage' },
  setMode(mode) {
    set((s) => (s.ui.mode === mode ? s : { ui: { ...s.ui, mode } }));
  },
});
