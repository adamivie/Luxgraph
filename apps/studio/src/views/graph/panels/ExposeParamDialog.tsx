/**
 * "Expose on subgraph…" (07 §8.5): key (validated `[a-z0-9_]+`, unique),
 * label, group and the map curve (identity or linear lo/hi for numeric
 * params), adding further inner targets to an existing key. Sends
 * `expose_param` on the subgraph's graph; "Unexpose" sends `unexpose_param`.
 * The subgraph node's inspector then shows the exposed params as ordinary
 * param rows (`set_param` on the host node).
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type EntityId, type ExposedParamDoc, type GraphTarget } from '@/model';

export interface ExposeParamDialogProps {
  /** The (inline or library) graph declaring the param. */
  readonly target: GraphTarget;
  readonly node: EntityId;
  readonly param: string;
  readonly existing: readonly ExposedParamDoc[];
  readonly onClose: () => void;
}

export function ExposeParamDialog(_props: ExposeParamDialogProps): ReactElement {
  throw new Error('owner: panels agent');
}
