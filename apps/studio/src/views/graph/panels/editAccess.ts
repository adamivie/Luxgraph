/**
 * Shared plumbing of the node editor panels: why edits are refused right now
 * (Show mode, show lock, read-only library graph), the document graph an edit
 * is expressed against, and sending local edits / ready engine commands as one
 * envelope with failures reported (07 §4.1 principle 4).
 *
 * Owner: panels agent.
 */

import { useStore } from 'zustand';

import {
  graphCommand,
  graphCommandAt,
  type GraphDoc,
  type GraphOp,
  type GraphTarget,
  type Json,
  type LocalEdit,
  readGraphAt,
} from '@/model';
import { type Command } from '@/net';
import { hasPermission, reportFailure, type ShellServices, useMode, useServices } from '@/shell';

import { applyGraphEdits } from '../commands/graphEdits';
import { GRAPH_FEATURES, hasGraphFeature } from '../graphFeatures';

export const SHOW_MODE_REASON = 'Show mode: graph structure and stored params are edited in Edit mode.';
export const SHOW_LOCK_REASON = 'The show is locked: edits are refused until an admin unlocks it.';
export const OFFLINE_REASON = 'Not connected to the engine.';

const NO_PERMISSIONS: readonly string[] = [];

/**
 * Why document edits of the graph editor are disabled, or null when they are
 * allowed: Show mode, an engaged show lock without the `show_lock` permission,
 * then the editor's own read-only reason (linked library graph).
 */
export function useEditBlock(readOnlyReason: string | null = null): string | null {
  const services = useServices();
  const mode = useMode();
  const locked = useStore(services.store, (s) => (s.status.engine?.show_lock ?? null) !== null);
  const permissions = useStore(services.store, (s) => s.conn.session?.permissions ?? NO_PERMISSIONS);
  if (mode === 'show') return SHOW_MODE_REASON;
  if (locked && !hasPermission(permissions, 'show_lock')) return SHOW_LOCK_REASON;
  return readOnlyReason;
}

/** The document graph `target.root` as currently viewed (edits are expressed against it). */
export function outerGraph(services: ShellServices, target: GraphTarget): GraphDoc | null {
  return readGraphAt(services.store.getState().doc.view, { root: target.root, chain: [] })?.graph ?? null;
}

/** Sends `edits` on `target` as one undo entry. Resolves false (already reported) on failure. */
export async function sendEdits(
  services: ShellServices,
  target: GraphTarget,
  edits: readonly LocalEdit[],
  label: string,
): Promise<boolean> {
  const outer = outerGraph(services, target);
  if (outer === null) {
    services.toasts.push({ severity: 'warn', message: `${label}: the graph no longer exists.`, key: 'graph:gone' });
    return false;
  }
  return applyGraphEdits(services, target, outer, edits, label);
}

/** Sends ready `Command` JSON (quick-fixes, graph ops) as one envelope labelled `label`. */
export async function sendCommands(
  services: ShellServices,
  commands: readonly Command[],
  label: string,
): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: ${OFFLINE_REASON}`, key: 'edit:offline' });
    return false;
  }
  try {
    await sync.submit({ commands, label });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return false;
  }
}

type RawGraph = Readonly<Record<string, Json>>;

function rec(v: Json | undefined): RawGraph | null {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return null;
  return v as RawGraph;
}

function inlineOf(graph: RawGraph, host: string): RawGraph | null {
  const node = rec(rec(graph['nodes'])?.[host]);
  return rec(rec(node?.['subgraph'])?.['Inline']);
}

function withInline(graph: RawGraph, host: string, inner: RawGraph): RawGraph {
  const nodes = rec(graph['nodes']) ?? {};
  const node = rec(nodes[host]) ?? {};
  return { ...graph, nodes: { ...nodes, [host]: { ...node, subgraph: { Inline: inner } } } };
}

/**
 * The command that applies `op` to the graph `target` points at: the native
 * graph op for a document graph, and for an inline subgraph with `nativeAt`
 * (feature `graph.at.v1`, M1c-C1 X1) the same op addressed with `at`. Without
 * it (older engines), one `set_subgraph` on the outermost host carrying the
 * inner graph rewritten by `rewrite` (every level rebuilt). Null when the
 * inline chain no longer exists.
 */
export function graphOpAt(
  target: GraphTarget,
  outer: GraphDoc,
  op: GraphOp,
  rewrite: (inner: RawGraph) => RawGraph,
  nativeAt = false,
): Command | null {
  if (target.chain.length === 0) return graphCommand(op);
  const levels: RawGraph[] = [outer.raw];
  for (const host of target.chain) {
    const parent = levels[levels.length - 1];
    const inner = parent === undefined ? null : inlineOf(parent, host);
    if (inner === null) return null;
    levels.push(inner);
  }
  if (nativeAt) return graphCommandAt(op, target.chain);
  let rebuilt = rewrite(levels[levels.length - 1] ?? outer.raw);
  for (let depth = target.chain.length - 1; depth >= 1; depth -= 1) {
    const parent = levels[depth];
    const host = target.chain[depth];
    if (parent === undefined || host === undefined) return null;
    rebuilt = withInline(parent, host, rebuilt);
  }
  const first = target.chain[0];
  if (first === undefined) return null;
  return graphCommand({ op: 'set_subgraph', graph: target.root, node: first, subgraph: { Inline: rebuilt } });
}

/** Sends `op` on `target` (inline targets addressed or rewritten, see {@link graphOpAt}) as one undo entry. */
export async function sendGraphOp(
  services: ShellServices,
  target: GraphTarget,
  op: GraphOp,
  rewrite: (inner: RawGraph) => RawGraph,
  label: string,
): Promise<boolean> {
  const outer = outerGraph(services, target);
  const nativeAt = hasGraphFeature(services, GRAPH_FEATURES.at);
  const command = outer === null ? null : graphOpAt(target, outer, op, rewrite, nativeAt);
  if (command === null) {
    services.toasts.push({ severity: 'warn', message: `${label}: the graph no longer exists.`, key: 'graph:gone' });
    return false;
  }
  return sendCommands(services, [command], label);
}

/** A keyed-map member set / removed in a raw graph field (`exposed`, `presets`). */
export function withMapEntry(graph: RawGraph, field: string, key: string, value: Json | null): RawGraph {
  const entries = Object.entries(rec(graph[field]) ?? {}).filter(([k]) => k !== key);
  if (value !== null) entries.push([key, value]);
  return { ...graph, [field]: Object.fromEntries(entries) };
}
