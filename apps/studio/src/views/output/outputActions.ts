/**
 * Output `UiAction`s (07 §12, §22.2): blackout (B), freeze (F), test pattern
 * menu (T), stop all tests (Esc in Output), find address (Ctrl+F), identify
 * selection (I, 100%), walk next/prev ([ ]), colour order wizard.
 *
 * Owner: patch agent.
 */

import { type UiAction } from '@/shell';

import { type OutputUiStore } from './outputStore';

export function createOutputActions(_store: OutputUiStore): readonly UiAction[] {
  throw new Error('owner: patch agent');
}
