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

import { memo, type ReactElement, type ReactNode } from 'react';

import { type DropClass, type EntityId, type NodeCatalogue, type ResolvedTypes } from '@/model';

import { type NodeDiagnostics } from '../graphContext';
import { type Lod, type Viewport } from '../graphEditorStore';
import * as css from './canvas.css';
import { NodeCard } from './NodeCard';
import { connectedOf, type Scene } from './scene';

export interface NodeLayerProps {
  readonly graphId: EntityId;
  readonly scene: Scene;
  readonly catalogue: NodeCatalogue;
  readonly types: ResolvedTypes | null;
  readonly diagnostics: NodeDiagnostics;
  /** Ids to mount (visible ∪ selected ∪ dragged; empty at `blocks` LOD). */
  readonly visible: readonly EntityId[];
  readonly lod: Lod;
  readonly readOnly: boolean;
  readonly viewport: Viewport;
  readonly selected: ReadonlySet<EntityId>;
  readonly primary: EntityId | null;
  /** Transient drag offset of the dragged nodes. */
  readonly drag: { readonly ids: ReadonlySet<EntityId>; readonly dx: number; readonly dy: number } | null;
  /** Drop classes per node while a wire is dragged (`dir:key` → class). */
  readonly drops: ReadonlyMap<EntityId, ReadonlyMap<string, DropClass>> | null;
  readonly tabStop: EntityId | null;
  readonly pinned: ReadonlySet<EntityId>;
  /** Nodes whose thumbnail tap is refused (engine preview slots busy). */
  readonly busy: ReadonlySet<EntityId>;
  readonly onToggleBypass: (node: EntityId, bypass: boolean) => void;
  /** Extra world-space content (palette ghost). */
  readonly children?: ReactNode;
}

const NO_DIAGNOSTICS: readonly never[] = [];

function NodeLayerImpl(props: NodeLayerProps): ReactElement {
  const { scene, viewport: v, drag } = props;
  return (
    <div
      className={css.nodeLayer}
      style={{ transform: `scale(${String(v.zoom)}) translate(${String(-v.x)}px, ${String(-v.y)}px)` }}
    >
      {props.visible.map((id) => {
        const node = scene.nodes.get(id);
        const geometry = scene.geometry.get(id);
        if (node === undefined || geometry === undefined) return null;
        const moving = drag?.ids.has(id) === true;
        return (
          <NodeCard
            key={id}
            graphId={props.graphId}
            node={node}
            descriptor={props.catalogue.get(node.ty)}
            geometry={geometry}
            types={props.types}
            diagnostics={props.diagnostics.byNode.get(id) ?? NO_DIAGNOSTICS}
            lod={props.lod}
            selected={props.selected.has(id)}
            primary={props.primary === id}
            ghost={scene.ghostNodes.get(id) ?? null}
            readOnly={props.readOnly}
            connected={connectedOf(scene, id)}
            drops={props.drops?.get(id) ?? null}
            offsetX={moving ? drag.dx : 0}
            offsetY={moving ? drag.dy : 0}
            tabStop={props.tabStop === id}
            pinned={props.pinned.has(id)}
            busy={props.busy.has(id)}
            onToggleBypass={props.onToggleBypass}
          />
        );
      })}
      {props.children}
    </div>
  );
}

export const NodeLayer = memo(NodeLayerImpl);
