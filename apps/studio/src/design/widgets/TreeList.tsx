/**
 * Virtualised tree list (07 §9.7 props list; devices list): ARIA tree with
 * roving focus, type-ahead, multi-select (Shift/Ctrl), drag handles for
 * reorder with a drop indicator, per-row glow chip and status glyph, inline
 * rename (F2). Renders only visible rows (10 k props at 60 fps).
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface TreeItem {
  readonly id: string;
  readonly label: string;
  readonly depth: number;
  readonly expandable: boolean;
  readonly expanded: boolean;
  /** Content colour for the row chip (`#rrggbb`), or null. */
  readonly color: string | null;
  readonly glyph?: string;
  readonly detail?: string;
  readonly locked?: boolean;
  readonly disabled?: boolean;
}

export interface TreeListProps {
  readonly label: string;
  readonly items: readonly TreeItem[];
  readonly selected: ReadonlySet<string>;
  readonly onSelect: (ids: readonly string[], primary: string | null) => void;
  readonly onToggle: (id: string) => void;
  readonly onReorder?: (id: string, beforeId: string | null) => void;
  readonly onRename?: (id: string, name: string) => void;
  readonly onContextMenu?: (id: string, x: number, y: number) => void;
  readonly rowHeight?: number;
}

export function TreeList(_props: TreeListProps): ReactNode {
  throw new Error('owner: design agent');
}
