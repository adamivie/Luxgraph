/**
 * Perform `UiAction`s (07 §13, §22.2): launch slot (1…8 on the focused
 * track), stop track, stop all (Shift+Esc), mute/solo focused strip (M / S).
 *
 * Owner: design agent.
 */

import { type UiAction } from '@/shell';

import { type ClipStateApi } from './useClipState';

export function createPerformActions(_clips: ClipStateApi): readonly UiAction[] {
  throw new Error('owner: design agent');
}
