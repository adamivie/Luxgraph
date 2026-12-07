/**
 * Props list (07 §9.7, dock panel): tree by assembly, tag filter, search;
 * drag to reorder `emitter_order` (`ReorderEmitters`, with the
 * "changes pixel order" warning); multi-select synced with the viewport;
 * context menu (rename, lock, enable, group, duplicate, delete, identify).
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

export function PropsList(): ReactNode {
  throw new Error('owner: stage agent');
}
