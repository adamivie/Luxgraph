/**
 * Linked-subgraph banner (07 §8.5): "Library graph *Rain* (linked)" with
 * "Edit library…" (opens the library graph itself, editable) and "Unlink"
 * (`set_subgraph` with an inline copy). Both disabled with a reason in Show
 * mode / show lock.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type EntityId } from '@/model';

export interface SubgraphBannerProps {
  readonly host: { readonly graph: EntityId; readonly node: EntityId };
  readonly library: { readonly id: EntityId; readonly name: string };
  readonly disabledReason: string | null;
}

export function SubgraphBanner(_props: SubgraphBannerProps): ReactElement {
  throw new Error('owner: panels agent');
}
