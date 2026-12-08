/**
 * Opening graphs from elsewhere (B2 brief "per-track/clip graph selection
 * from Perform/Content"): the graph and focused instance of a track's fixed
 * clip, a clip slot, or an insert; plus `useOpenGraph`, which navigates to
 * Content, opens the target in the editor store and selects it in the shell.
 * Perform's strips and clip grid call it (an "Edit graph" action on each),
 * and `reveal({k:'graph'|'node'})` routes through it.
 *
 * Owner: panels agent.
 */

import { type EntityId } from '@/model';

import { type FocusedInstance } from '../graphEditorStore';

export interface GraphOpenRequest {
  readonly graph: EntityId;
  readonly instance: FocusedInstance;
  /** Node to select and frame after opening. */
  readonly node?: EntityId;
  /** Owner shown as the first crumb ("Track 2 › Clip Plasma"). */
  readonly ownerLabel?: string;
}

/** The graph a track plays (its fixed clip), from the document view. */
export function graphOfTrack(_view: unknown, _track: EntityId): GraphOpenRequest | null {
  throw new Error('owner: panels agent');
}

/** The graph of a clip slot of a track. */
export function graphOfClipSlot(_view: unknown, _track: EntityId, _slot: number): GraphOpenRequest | null {
  throw new Error('owner: panels agent');
}

/** The Effect graph of an insert. */
export function graphOfInsert(_view: unknown, _insert: EntityId): GraphOpenRequest | null {
  throw new Error('owner: panels agent');
}

/** Navigates to Content and opens `req`. */
export function useOpenGraph(): (req: GraphOpenRequest) => void {
  throw new Error('owner: panels agent');
}

/** `GraphOwner` JSON of a focused instance (`node_tap` / `graph.types` `instance`), null for auto. */
export function instanceJson(_i: FocusedInstance): unknown {
  throw new Error('owner: panels agent');
}
