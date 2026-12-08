/**
 * "Presets ▾" in the node inspector header (07 §8.9): node presets of the
 * node's type (`nodePresets.ts` library) and single-node graph presets;
 * choosing one sends `apply_node_preset` (one undo entry). Hover preview
 * (live recall into the preview instance, reverted on hover-out) needs
 * `live.set` on the preview instance's slots and is never offered in Show
 * mode. "Save current as preset…" stores the node's stored values.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type EntityId, type GraphTarget, type NodeDoc } from '@/model';

export interface NodePresetsMenuProps {
  readonly target: GraphTarget;
  readonly node: NodeDoc;
  readonly graphId: EntityId;
  readonly readOnly: boolean;
}

export function NodePresetsMenu(_props: NodePresetsMenuProps): ReactElement {
  throw new Error('owner: panels agent');
}
