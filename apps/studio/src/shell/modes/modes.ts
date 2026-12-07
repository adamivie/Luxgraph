/**
 * Workspace modes as routes (07 §6.2): each mode has a path, a label and its
 * `Ctrl+1…6` shortcut. Switching modes never changes engine state.
 */

import { isWorkspaceMode, WORKSPACE_MODES, type WorkspaceMode } from '@/state';

export interface ModeInfo {
  readonly id: WorkspaceMode;
  readonly label: string;
  readonly path: string;
  readonly keys: readonly string[];
  /** Shown as a tab in the top bar (Show is also entered with F11, 07 §6.1). */
  readonly tab: boolean;
}

export const MODES: Readonly<Record<WorkspaceMode, ModeInfo>> = {
  stage: { id: 'stage', label: 'Stage', path: '/stage', keys: ['Mod+1'], tab: true },
  content: { id: 'content', label: 'Content', path: '/content', keys: ['Mod+2'], tab: true },
  perform: { id: 'perform', label: 'Perform', path: '/perform', keys: ['Mod+3'], tab: true },
  arrange: { id: 'arrange', label: 'Arrange', path: '/arrange', keys: ['Mod+4'], tab: true },
  output: { id: 'output', label: 'Output', path: '/output', keys: ['Mod+5'], tab: true },
  show: { id: 'show', label: 'Show', path: '/show', keys: ['Mod+6', 'F11'], tab: true },
};

export const TAB_MODES: readonly WorkspaceMode[] = WORKSPACE_MODES.filter((m) => MODES[m].tab);

/** The mode a path shows, or null when the path is not a mode route. */
export function modeFromPath(pathname: string): WorkspaceMode | null {
  const seg = pathname.replace(/\/+$/, '').split('/')[1] ?? '';
  return isWorkspaceMode(seg) ? seg : null;
}
