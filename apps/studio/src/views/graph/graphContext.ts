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

import { useCallback, useMemo, useSyncExternalStore } from 'react';
import { useStore } from 'zustand';

import {
  builtinCatalogue,
  type EntityId,
  type GraphRead,
  type GraphTarget,
  type NodeCatalogue,
  readGraphAt,
  type ResolvedTypes,
  targetKey,
} from '@/model';
import { type ShellServices, useServices } from '@/shell';

import {
  diagnosticsAt,
  EMPTY_DIAGNOSTICS,
  graphApiFor,
  type GraphQueryStore,
  withRememberedTypes,
  type NodeDiagnostics as GraphApiDiagnostics,
} from './graphApi';
import { createGraphEditorStore, type GraphEditor, type GraphEditorStore } from './graphEditorStore';
import { instanceJson } from './panels/graphNavigation';

const editorStores = new WeakMap<ShellServices, GraphEditorStore>();

const PREF_SNAP = 'graph.snap';
const PREF_MINIMAP = 'graph.minimap';

function parseBool(v: unknown): boolean | undefined {
  return typeof v === 'boolean' ? v : undefined;
}

/** The editor store of this window (created on first use; snap/minimap prefs persist). */
export function graphStoreFor(services: ShellServices): GraphEditorStore {
  let s = editorStores.get(services);
  if (s === undefined) {
    const store = createGraphEditorStore({
      snap: services.prefs.get(PREF_SNAP, parseBool, true),
      showMinimap: services.prefs.get(PREF_MINIMAP, parseBool, true),
    });
    store.subscribe((next, prev) => {
      if (next.snap !== prev.snap) services.prefs.set(PREF_SNAP, next.snap);
      if (next.showMinimap !== prev.showMinimap) services.prefs.set(PREF_MINIMAP, next.showMinimap);
    });
    followDocument(services.store, store);
    editorStores.set(services, store);
    s = store;
  }
  return s;
}

/**
 * Keeps an editor store's per-document state with the document it named: when the engine
 * replaces the document (`docGeneration`: a project open, new or recover from any client),
 * the selection and the rest are cleared (C1 verification §6.9: the canvas kept the old
 * selection after a reopen). Returns the unsubscribe.
 */
export function followDocument(
  app: { readonly subscribe: (fn: (s: { docGeneration: number }, p: { docGeneration: number }) => void) => () => void },
  editor: GraphEditorStore,
): () => void {
  return app.subscribe((next, prev) => {
    if (next.docGeneration !== prev.docGeneration) editor.getState().resetForDocument();
  });
}

/** Selector over this window's editor store. */
export function useGraphEditor<T>(selector: (s: GraphEditor) => T): T {
  return useStore(graphStoreFor(useServices()), selector);
}

/** The graph the editor shows, read from the document view (null when the target is gone). */
export function useGraphRead(target: GraphTarget | null): GraphRead | null {
  const { store } = useServices();
  const graphs = useStore(store, (s) => s.doc.view['graphs']);
  const key = target === null ? null : targetKey(target);
  // `readGraphAt` memoizes per graph JSON, so unchanged levels keep their read identity.
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `key` captures `target` by value.
  return useMemo(() => (target === null ? null : readGraphAt({ graphs }, target)), [graphs, key]);
}

/** Built-in catalogue plus the user types of the current root graph (`graph.node_types`, refetched when its shader nodes change). */
export function useCatalogue(graph: EntityId | null): NodeCatalogue {
  const services = useServices();
  const fetched = useGraphQuery('nodeTypes', graph, null);
  const memory = graphApiFor(services).userTypes;
  const remembered = useSyncExternalStore(memory.subscribe, memory.snapshot, memory.snapshot);
  return useMemo(() => withRememberedTypes(fetched, remembered), [fetched, remembered]);
}

/** `graph.types` of the root graph for the focused instance, refetched on `diag`/compile epochs. */
export function useResolvedTypes(graph: EntityId | null): ResolvedTypes | null {
  const services = useServices();
  const focused = useStore(graphStoreFor(services), (s) => s.focusedInstance);
  return useGraphQuery('types', graph, instanceJson(focused));
}

/** Diagnostics of a graph by node / edge (`graph.diagnostics` merged with the `diag` topic). */
export type NodeDiagnostics = GraphApiDiagnostics;

/** `graph.diagnostics` of the root graph, refetched (debounced 250 ms) after each graph patch and each `diag` message. */
export function useGraphDiagnostics(graph: EntityId | null): NodeDiagnostics {
  return useGraphQuery('diagnostics', graph, null);
}

/** The diagnostics of the graph `target` points at (inline subgraphs: those under its pointer, M1c-C1 X1). */
export function useTargetDiagnostics(target: GraphTarget | null): NodeDiagnostics {
  const all = useGraphDiagnostics(target?.root ?? null);
  const key = target === null ? null : targetKey(target);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `key` captures `target` by value.
  return useMemo(() => (target === null ? all : diagnosticsAt(all, target)), [all, key]);
}

interface QueryValues {
  readonly types: ResolvedTypes | null;
  readonly diagnostics: NodeDiagnostics;
  readonly nodeTypes: NodeCatalogue;
}

const QUERY_EMPTY: QueryValues = { types: null, diagnostics: EMPTY_DIAGNOSTICS, nodeTypes: builtinCatalogue() };

function useGraphQuery<K extends keyof QueryValues>(
  kind: K,
  graph: EntityId | null,
  instance: unknown,
): QueryValues[K] {
  const services = useServices();
  const store = graphApiFor(services)[kind] as unknown as GraphQueryStore<QueryValues[K]>;
  const instanceKey = JSON.stringify(instance ?? null);
  const subscribe = useCallback(
    (fn: () => void) => (graph === null ? () => undefined : store.subscribe(graph, JSON.parse(instanceKey), fn)),
    [store, graph, instanceKey],
  );
  const read = useCallback(
    () => (graph === null ? QUERY_EMPTY[kind] : store.read(graph, JSON.parse(instanceKey))),
    [store, graph, instanceKey, kind],
  );
  return useSyncExternalStore(subscribe, read, read);
}
