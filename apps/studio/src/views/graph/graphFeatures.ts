/**
 * Negotiated engine features the node editor gates on (01 §10.2,
 * docs/dev/M1c-C1.md §2.1). The engine advertises a feature only once its
 * behaviour works, so the editor sends a new wire shape (`at`,
 * `materialize_converter`, node preset commands, `telemetry_frames`) only to an
 * engine that serves it, and keeps the older path otherwise.
 *
 * Owner: nodeeditor agent.
 */

import { useStore } from 'zustand';

import { type ShellServices, useServices } from '@/shell';

/** The C1 features of the node editor. */
export const GRAPH_FEATURES = {
  /** Graph commands and `node_tap` inside inline subgraphs (X1). */
  at: 'graph.at.v1',
  /** `materialize_converter` (X2). */
  materialize: 'graph.materialize.v1',
  /** `/project/node_presets` and its commands (X4). */
  nodePresets: 'node_presets.v1',
  /** `stream.open {kind: "telemetry_frames"}` (X5). */
  telemetryFrames: 'telemetry.frames.v1',
  /** `stream.closed` notifications (A2 deviation 12). */
  streamClosed: 'stream.closed.v1',
} as const;

export type GraphFeature = (typeof GRAPH_FEATURES)[keyof typeof GRAPH_FEATURES];

/** True when the current session negotiated `feature` (read once, for event handlers). */
export function hasGraphFeature(services: Pick<ShellServices, 'store'>, feature: GraphFeature): boolean {
  return services.store.getState().conn.session?.features.includes(feature) === true;
}

/** Reactive {@link hasGraphFeature}. */
export function useGraphFeature(feature: GraphFeature): boolean {
  const { store } = useServices();
  return useStore(store, (s) => s.conn.session?.features.includes(feature) === true);
}
