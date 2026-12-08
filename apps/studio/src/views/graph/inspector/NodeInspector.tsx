/**
 * Node inspector (07 §8.7), contributed to the shell inspector panel for
 * `{k: 'node', id, graph}`: header (label field, type, category chip,
 * bypass / mute toggles, "Presets ▾" (`NodePresetsMenu`), docs disclosure),
 * the live thumbnail at inspector size (480 × 270 tap while shown), then one
 * `ParamRow` per descriptor param grouped by `InspectorSection`, then the
 * node's inputs with their resolved types and sources, then exposed params
 * for subgraph nodes. Param panels contributed for the node type
 * (`paramPanels.ts`, e.g. the WGSL code editor for `user.shader:` nodes after
 * M1c B1) render above the generic rows.
 *
 * Multi-selection: common params of same-type nodes edit together (one
 * envelope); mixed types show a summary.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type InspectorProps } from '@/shell';

export function NodeInspector(_props: InspectorProps): ReactElement {
  throw new Error('owner: panels agent');
}
