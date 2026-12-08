/**
 * Per-window node editor state shared by the Content view and the inspector
 * the shell renders outside it: the editor store, the current graph read
 * (memoized from the document view and the target), the catalogue with the
 * graph's user types, resolved port types (`graph.types`) and diagnostics
 * (`graph.diagnostics`).
 *
 * Owner: canvas agent (`graphStoreFor`, `useGraphEditor`, `useGraphRead`);
 * panels agent (`useCatalogue`, `useResolvedTypes`, `useGraphDiagnostics`).
 */

import {
  type EntityId,
  type GraphDiagnosticInfo,
  type GraphRead,
  type GraphTarget,
  type NodeCatalogue,
  type ResolvedTypes,
} from '@/model';
import { type ShellServices } from '@/shell';

import { type GraphEditor, type GraphEditorStore } from './graphEditorStore';

/** The editor store of this window (created on first use; snap/minimap prefs persist). */
export function graphStoreFor(_services: ShellServices): GraphEditorStore {
  throw new Error('owner: canvas agent');
}

/** Selector over this window's editor store. */
export function useGraphEditor<T>(_selector: (s: GraphEditor) => T): T {
  throw new Error('owner: canvas agent');
}

/** The graph the editor shows, read from the document view (null when the target is gone). */
export function useGraphRead(_target: GraphTarget | null): GraphRead | null {
  throw new Error('owner: canvas agent');
}

/** Built-in catalogue plus the user types of the current root graph (`graph.node_types`, refetched when its shader nodes change). */
export function useCatalogue(_graph: EntityId | null): NodeCatalogue {
  throw new Error('owner: panels agent');
}

/** `graph.types` of the root graph for the focused instance, refetched on `diag`/compile epochs. */
export function useResolvedTypes(_graph: EntityId | null): ResolvedTypes | null {
  throw new Error('owner: panels agent');
}

/** Diagnostics of a node, from `graph.diagnostics` and the `diag` topic. */
export interface NodeDiagnostics {
  readonly byNode: ReadonlyMap<EntityId, readonly GraphDiagnosticInfo[]>;
  readonly byEdge: ReadonlyMap<EntityId, readonly GraphDiagnosticInfo[]>;
  /** Diagnostics not attached to a node or edge of this graph (gutter list). */
  readonly other: readonly GraphDiagnosticInfo[];
}

/** `graph.diagnostics` of the root graph, refetched (debounced 250 ms) after each graph patch and each `diag` message. */
export function useGraphDiagnostics(_graph: EntityId | null): NodeDiagnostics {
  throw new Error('owner: panels agent');
}
