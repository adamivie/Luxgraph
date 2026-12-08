/**
 * Requests to focus a node's code editor (docs/dev/M1c-B3.md §3.8, §3.10):
 * "New shader node" focuses the created node's editor, "Open shader editor at
 * error line" (node diagnostic badge) selects the node and reveals the span.
 * One pending request per window; the node's `ShaderEditorPanel` consumes it
 * when it mounts (or at once when it is already mounted).
 */

import { type EntityId, type SourceSpan } from '@/model';
import { type ShellServices } from '@/shell';

import { graphStoreFor } from '../graphContext';

export interface ShaderFocusRequest {
  readonly node: EntityId;
  readonly span: SourceSpan | null;
}

interface Slot {
  pending: ShaderFocusRequest | null;
  readonly listeners: Set<() => void>;
}

const perWindow = new WeakMap<ShellServices, Slot>();

function slotOf(services: ShellServices): Slot {
  let s = perWindow.get(services);
  if (s === undefined) {
    s = { pending: null, listeners: new Set() };
    perWindow.set(services, s);
  }
  return s;
}

/** Asks the editor of `node` to take focus (and reveal `span`). */
export function requestShaderFocus(services: ShellServices, node: EntityId, span: SourceSpan | null = null): void {
  const slot = slotOf(services);
  slot.pending = { node, span };
  for (const l of [...slot.listeners]) l();
}

/** Takes the pending request for `node`, if any. */
export function takeShaderFocus(services: ShellServices, node: EntityId): ShaderFocusRequest | null {
  const slot = slotOf(services);
  if (slot.pending?.node !== node) return null;
  const req = slot.pending;
  slot.pending = null;
  return req;
}

/** Calls `fn` when a request is made (the listener checks whether it is its node). */
export function onShaderFocusRequest(services: ShellServices, fn: () => void): () => void {
  const slot = slotOf(services);
  slot.listeners.add(fn);
  return () => {
    slot.listeners.delete(fn);
  };
}

/** Selects `node` of `graph` (inspector shows it) and focuses its code editor at `span`. */
export function openShaderEditorAt(
  services: ShellServices,
  graph: EntityId,
  node: EntityId,
  span: SourceSpan | null,
): void {
  const store = graphStoreFor(services);
  if (store.getState().target?.root === graph) store.getState().select({ nodes: [node] }, 'replace', node);
  const cur = services.ui.getState().selection;
  if (cur?.k !== 'node' || cur.id !== node) services.ui.getState().select({ k: 'node', id: node, graph });
  requestShaderFocus(services, node, span);
}

/** The graph and node a diagnostic target path points at (`/graphs/<g>/nodes/<n>…`), or null. */
export function nodeOfTarget(target: string | null | undefined): { graph: EntityId; node: EntityId } | null {
  if (typeof target !== 'string') return null;
  const m = /^\/graphs\/([^/]+)\/nodes\/([^/]+)/.exec(target);
  if (m?.[1] === undefined || m[2] === undefined) return null;
  return { graph: m[1], node: m[2] };
}
