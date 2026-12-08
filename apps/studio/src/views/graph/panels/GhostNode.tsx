/**
 * Ghost node preview (07 §8.2): while a palette row is active or dragged, a
 * translucent dashed card (`state.ghost` colour, ◌ glyph) of the node type is
 * drawn at the creation point in the canvas's world layer, with the wire it
 * would get (drop class + converter glyph preview). Uses the same
 * `nodeGeometry` as real cards so the ghost lands exactly where the node will.
 *
 * Owner: panels agent.
 */

import { type ReactElement } from 'react';

import { type DropClass, type NodeDescriptor } from '@/model';

export interface GhostNodeProps {
  readonly descriptor: NodeDescriptor;
  /** World position. */
  readonly at: readonly [number, number];
  /** Wire preview from the palette's `fromPort`. */
  readonly wire: { readonly from: readonly [number, number]; readonly drop: DropClass } | null;
}

export function GhostNode(_props: GhostNodeProps): ReactElement {
  throw new Error('owner: panels agent');
}
