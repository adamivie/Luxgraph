/**
 * `shader.status {graph}` cache for the editor (same pattern as
 * `../graphApi.ts`: fetched on first reader, refetched debounced on the
 * graph's mirror changes, on `diag` (compile epochs) and on reconnect;
 * stale responses dropped by sequence). One store per window; every open
 * shader editor of a graph shares one request. `refresh` asks again at once
 * (after Enable / Retry GPU).
 */

import { useCallback, useState, useSyncExternalStore } from 'react';

import { type EntityId, parseShaderStatus, type ShaderNodeStatus, type ShaderStatusResult } from '@/model';
import { type ShellServices, useServices } from '@/shell';

import { type GraphQuery, GraphQueryStore, usesUserTypes } from '../graphApi';

const STATUS_QUERY: GraphQuery<ShaderStatusResult | null> = {
  empty: null,
  request: (graph, _instance, graphJson) =>
    usesUserTypes(graphJson) ? { method: 'shader.status', params: { graph } } : null,
  parse: (_graph, res) => parseShaderStatus(res),
};

const perWindow = new WeakMap<ShellServices, GraphQueryStore<ShaderStatusResult | null>>();

/** The window's `shader.status` store. */
export function shaderStatusFor(services: ShellServices): GraphQueryStore<ShaderStatusResult | null> {
  let s = perWindow.get(services);
  if (s === undefined) {
    s = new GraphQueryStore(services, STATUS_QUERY);
    perWindow.set(services, s);
  }
  return s;
}

export interface ShaderStatusRead {
  /** The status of the node, or null while unknown (or not a top-level shader node, R3). */
  readonly status: ShaderNodeStatus | null;
  /** Refetch now. */
  readonly refresh: () => void;
}

/** The status of one node; `graph` null (inline subgraph, R3) reads nothing. */
export function useShaderStatus(graph: EntityId | null, node: EntityId): ShaderStatusRead {
  const services = useServices();
  const store = shaderStatusFor(services);
  // A new instance key is a new entry: it fetches at once (the old one is released).
  const [nonce, setNonce] = useState(0);
  const subscribe = useCallback(
    (fn: () => void) => (graph === null ? () => undefined : store.subscribe(graph, nonce, fn)),
    [store, graph, nonce],
  );
  const read = useCallback(() => (graph === null ? null : store.read(graph, nonce)), [store, graph, nonce]);
  const result = useSyncExternalStore(subscribe, read, read);
  const refresh = useCallback(() => {
    setNonce((n) => n + 1);
  }, []);
  return { status: result?.nodes.find((n) => n.node === node) ?? null, refresh };
}
