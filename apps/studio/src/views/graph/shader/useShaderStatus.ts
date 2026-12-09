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
  /** The status of the node, or null while unknown. */
  readonly status: ShaderNodeStatus | null;
  /** Refetch now. */
  readonly refresh: () => void;
}

/** True when `status` is the node `node` at the host chain `chain` (`shader.status` lists inline subgraphs' nodes with their `at`, M1c-C1 §6.6). */
export function isStatusOf(status: ShaderNodeStatus, chain: readonly EntityId[], node: EntityId): boolean {
  const at = status.at ?? [];
  return status.node === node && at.length === chain.length && at.every((h, i) => h === chain[i]);
}

/**
 * The status of node `node` of the graph `graph` reached through the inline
 * host chain `chain` (empty: the graph itself); `graph` null (an inline
 * subgraph on an engine without `graph.at.v1`) reads nothing.
 */
export function useShaderStatus(graph: EntityId | null, chain: readonly EntityId[], node: EntityId): ShaderStatusRead {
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
  return { status: result?.nodes.find((n) => isStatusOf(n, chain, node)) ?? null, refresh };
}
