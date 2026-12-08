/**
 * `shader.status {graph}` cache for the editor (same pattern as
 * `../graphApi.ts`: fetched on first reader, refetched debounced on the
 * graph's mirror changes, on `diag` (compile epochs) and on reconnect;
 * stale responses dropped by sequence).
 *
 * Owner: editor agent.
 */

import { type EntityId, type ShaderNodeStatus } from '@/model';

/** The status of one node, or null while unknown (or not a shader node). */
export function useShaderStatus(graph: EntityId, node: EntityId): ShaderNodeStatus | null {
  void graph;
  void node;
  throw new Error('owner: editor agent');
}
