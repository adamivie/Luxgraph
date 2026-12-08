/**
 * Deterministic node card geometry: size and port anchor positions computed
 * from the descriptor, the node's wired param rows and the LOD, never
 * measured from the DOM. Wires, hit tests and the minimap use the same
 * numbers as the CSS of the card (shared constants), so nothing reads layout
 * on the hot path (07 §23.1 budget).
 *
 * Owner: canvas agent.
 */

import { type EdgeDoc, type EntityId, type NodeDescriptor, type NodeDoc, type PortKeyDoc } from '@/model';

import { type Lod } from '../graphEditorStore';

/** Card metrics (px at zoom 1); the card CSS reads the same values. */
export const NODE_METRICS = {
  width: 216,
  header: 30,
  portRow: 22,
  paramRow: 22,
  thumbnail: { w: 192, h: 108 },
  padding: 8,
  compactWidth: 168,
} as const;

export interface PortAnchor {
  readonly port: PortKeyDoc;
  /** Offset from the node's top-left (px at zoom 1). */
  readonly dx: number;
  readonly dy: number;
}

export interface NodeGeometry {
  readonly w: number;
  readonly h: number;
  readonly inputs: readonly PortAnchor[];
  readonly outputs: readonly PortAnchor[];
  /** Param rows shown on the card (wired params always; others when `full`). */
  readonly params: readonly PortAnchor[];
  /** Thumbnail slot, when the node has a previewable output and the LOD shows it. */
  readonly thumbnail: { readonly dx: number; readonly dy: number; readonly w: number; readonly h: number } | null;
}

/**
 * Geometry of one node. `descriptor` is undefined for unknown types (the card
 * then shows the stored ports from incident edges and an E0101 badge).
 */
export function nodeGeometry(
  _node: NodeDoc,
  _descriptor: NodeDescriptor | undefined,
  _incident: readonly EdgeDoc[],
  _lod: Lod,
  _collapsed: boolean,
): NodeGeometry {
  throw new Error('owner: canvas agent');
}

/** World position of a port anchor (`pos + offset`), with an optional drag offset for moving nodes. */
export function anchorWorld(
  _node: NodeDoc,
  _geometry: NodeGeometry,
  _port: PortKeyDoc,
  _drag: { readonly ids: ReadonlySet<EntityId>; readonly dx: number; readonly dy: number } | null,
): readonly [number, number] | null {
  throw new Error('owner: canvas agent');
}
