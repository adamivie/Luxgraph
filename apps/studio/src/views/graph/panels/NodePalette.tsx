/**
 * Node palette overlay (07 §8.2): a floating glass popover at the cursor with
 * a search field (combobox), category tabs from `CATEGORY_ORDER`, and a
 * results listbox. Each row: category colour chip, label with match
 * highlights, port signature (`Field·Color → Frame`), the drop-class badge
 * when opened from a wire (`=`, `↑`, converter glyph, "needs conversion"),
 * and the node's doc line. The active row drives the ghost preview on the
 * canvas (`GhostNode`). Enter creates + wires (one envelope: `add_node` +
 * `connect`, client ids, ghost until confirmed); Shift+Enter creates without
 * wiring; dragging a row onto the canvas creates at the drop point.
 *
 * ARIA: combobox + listbox pattern (APG), `aria-activedescendant`.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type GraphKind, type NodeCatalogue } from '@/model';

export interface NodePaletteProps {
  readonly catalogue: NodeCatalogue;
  readonly context: GraphKind;
  /** Library graphs offered as subgraph hits. */
  readonly libraries: readonly { readonly id: string; readonly name: string }[];
}

export function NodePalette(_props: NodePaletteProps): ReactElement | null {
  throw new Error('owner: panels agent');
}
