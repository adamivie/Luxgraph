/**
 * Bookmarks popover (07 §10.4): personal bookmarks 1…9 and shared views
 * (`Stage.views`; "Save as shared view" → `AddView`, remove →
 * `RemoveView`), the auto "Audience" view; recall eases over 200 ms.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

import { type CameraState } from '@/viewport';
export interface BookmarksMenuProps {
  readonly onRecall: (camera: CameraState) => void;
  readonly current: () => CameraState;
}

export function BookmarksMenu(_props: BookmarksMenuProps): ReactNode {
  throw new Error('owner: stage agent');
}
