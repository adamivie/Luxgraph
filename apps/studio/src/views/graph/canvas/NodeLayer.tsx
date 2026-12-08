/**
 * Virtualised node layer: mounts a `NodeCard` only for nodes whose rectangle
 * intersects the visible world rect (+1 screen of margin), plus selected and
 * dragged nodes (focus and drag must survive scrolling). The layer is one
 * absolutely positioned element with `transform: translate() scale()`, so
 * pan/zoom never re-renders cards; at `blocks` LOD cards are not mounted at
 * all and the wire canvas draws node blocks instead (B2 doc §6).
 *
 * Owner: canvas agent.
 */

import { type ReactElement } from 'react';

import { type EntityId, type GraphDoc, type NodeCatalogue, type ResolvedTypes } from '@/model';

import { type NodeDiagnostics } from '../graphContext';
import { type Lod } from '../graphEditorStore';
import { type NodeGeometry } from './nodeGeometry';

export interface NodeLayerProps {
  readonly graph: GraphDoc;
  readonly catalogue: NodeCatalogue;
  readonly types: ResolvedTypes | null;
  readonly diagnostics: NodeDiagnostics;
  readonly geometry: ReadonlyMap<EntityId, NodeGeometry>;
  readonly visible: readonly EntityId[];
  readonly lod: Lod;
  readonly readOnly: boolean;
}

export function NodeLayer(_props: NodeLayerProps): ReactElement {
  throw new Error('owner: canvas agent');
}
