/**
 * The graph canvas (07 §8.1): a focusable application region holding, back
 * to front, the dot-grid background, the wire `<canvas>` (`WireLayer`), the
 * virtualised node layer (`NodeLayer`, one CSS transform for pan/zoom), the
 * converter glyph buttons, ghosts of pending edits, the marquee, and the
 * minimap. Pointer and key events go through `interaction.step`; effects are
 * run here (selection, `graphEdits`, palette, subgraph entry).
 *
 * Accessible name: "Graph {name}"; `aria-describedby` points at the
 * keyboard help; nodes are reachable with arrow keys / Tab (B2 doc §8).
 *
 * Owner: canvas agent.
 */

import { type ReactElement } from 'react';

import { type GraphRead, type GraphTarget, type NodeCatalogue, type ResolvedTypes } from '@/model';

import { type NodeDiagnostics } from '../graphContext';

export interface GraphCanvasProps {
  readonly target: GraphTarget;
  readonly read: GraphRead;
  readonly catalogue: NodeCatalogue;
  readonly types: ResolvedTypes | null;
  readonly diagnostics: NodeDiagnostics;
  /** Linked library graph or show lock: every editing affordance is disabled with this reason. */
  readonly readOnlyReason: string | null;
}

export function GraphCanvas(_props: GraphCanvasProps): ReactElement {
  throw new Error('owner: canvas agent');
}
