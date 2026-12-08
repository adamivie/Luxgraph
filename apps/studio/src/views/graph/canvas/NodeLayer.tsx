/**
 * Virtualised node layer: mounts a `NodeCard` only for nodes whose rectangle
 * intersects the visible world rect (+1 screen of margin), plus selected and
 * dragged nodes (focus and drag must survive scrolling). The layer is one
 * absolutely positioned element whose `transform: scale() translate()` the
 * canvas sets imperatively on every viewport change (`ref`), so pan/zoom
 * re-renders neither the layer nor its cards; at `blocks` LOD cards are not mounted at
 * all and the wire canvas draws node blocks instead (B2 doc §6).
 *
 * One compositor layer: the wire `<canvas>` below is a composited layer, so
 * every card above it must be composited too, and Chromium's layerizer does
 * not merge far-apart paint chunks into one layer (its sparsity heuristic):
 * 90 mounted cards became 90 layers, each pushed to the compositor on every
 * pan/zoom frame. An invisible, inert extent box spanning the graph bounds
 * makes the layer dense, so all cards share the node layer's one layer
 * (measured in the pinned CI image: 92 → 13 layers).
 *
 * Owner: canvas agent.
 */

import { memo, type ReactElement, type ReactNode, type Ref } from 'react';

import { type DropClass, type EntityId, type NodeCatalogue, type ResolvedTypes } from '@/model';

import { type NodeDiagnostics } from '../graphContext';
import { type Lod } from '../graphEditorStore';
import * as css from './canvas.css';
import { type PerfBadgeModel } from '../perf/perfModel';
import { NodeCard } from './NodeCard';
import { connectedOf, type Scene } from './scene';
import { type Rect } from './viewportMath';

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
  /** The layer element; its pan/zoom transform is set through this ref, not by rendering. */
  readonly ref?: Ref<HTMLDivElement>;
  readonly selected: ReadonlySet<EntityId>;
  readonly primary: EntityId | null;
  /** Transient drag offset of the dragged nodes. */
  readonly drag: { readonly ids: ReadonlySet<EntityId>; readonly dx: number; readonly dy: number } | null;
  /** Drop classes per node while a wire is dragged (`dir:key` → class). */
  readonly drops: ReadonlyMap<EntityId, ReadonlyMap<string, DropClass>> | null;
  readonly tabStop: EntityId | null;
  readonly pinned: ReadonlySet<EntityId>;
  /** Nodes whose thumbnail tap is refused (engine preview slots busy), with the engine's reason. */
  readonly busy: ReadonlyMap<EntityId, string>;
  /** Perf overlay badges (empty while the overlay is off; 07 §8.8 R9). */
  readonly perf: ReadonlyMap<EntityId, PerfBadgeModel>;
  readonly onToggleBypass: (node: EntityId, bypass: boolean) => void;
  /** World rect the cards occupy (graph bounds plus a margin), see the extent box above; null when empty. */
  readonly extent: Rect | null;
  /** Extra world-space content (palette ghost). */
  readonly children?: ReactNode;
}

const NO_DIAGNOSTICS: readonly never[] = [];

function NodeLayerImpl({ ref, ...props }: NodeLayerProps): ReactElement {
  const { scene, drag } = props;
  return (
    <div ref={ref} className={css.nodeLayer}>
      {props.extent !== null && (
        <div
          className={css.layerExtent}
          aria-hidden="true"
          style={{ left: props.extent.x, top: props.extent.y, width: props.extent.w, height: props.extent.h }}
        />
      )}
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
            busy={props.busy.get(id) ?? null}
            perf={props.perf.get(id) ?? null}
            onToggleBypass={props.onToggleBypass}
          />
        );
      })}
      {props.children}
    </div>
  );
}

export const NodeLayer = memo(NodeLayerImpl);
