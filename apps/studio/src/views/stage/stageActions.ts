/**
 * Stage `UiAction`s (07 §6.4, §22.2): tools (V W E R A D M U B), views
 * (P F T S, Home, `.`), bookmarks (Ctrl+1…9 save / 1…9 recall when the
 * viewport is focused), duplicate (Ctrl+D), array (Shift+A), delete, lock,
 * mirror/align/distribute, group, labels (N), wiring (Shift+W), address
 * labels (Alt+A), import. Registered while Stage mode is mounted.
 *
 * Owner: stage agent.
 */

import { type UiAction } from '@/shell';

import { type StageUiStore } from './stageStore';

export function createStageActions(_store: StageUiStore): readonly UiAction[] {
  throw new Error('owner: stage agent');
}
