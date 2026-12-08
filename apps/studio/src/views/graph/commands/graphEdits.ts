/**
 * Graph edits through `EngineSync` (07 §4.5): one envelope per gesture,
 * predictions for `move_nodes`, `set_param`, `set_bypass` and labels, ghosts
 * (`GhostSpec` create/remove at the node/edge pointer) for structural ops,
 * and gestures (`gesture.begin` → `cmd.apply {group}`… → `gesture.end`) for
 * multi-envelope interactions so each is still one undo entry. Edits on an
 * inline subgraph target are the same native ops addressed with `at` when the
 * engine negotiated `graph.at.v1` (M1c-C1 X1), else one `set_subgraph`
 * rewrite of the host (older engines).
 *
 * Every function resolves `true` when the engine applied the edit; failures
 * are reported (toast + inline error), and the prediction is dropped so the
 * view returns to the mirror (07 §4.1 principle 4).
 *
 * Owner: canvas agent.
 */

import { type Draft } from 'immer';

import {
  editAt,
  graphCommandAt,
  type GraphOp,
  type EntityId,
  type GraphDoc,
  graphPointer,
  type GraphTarget,
  type Json,
  type LocalEdit,
  parsePortKey,
  type PortKeyDoc,
} from '@/model';
import { type GroupRef } from '@/net';
import { reportFailure, type ShellServices } from '@/shell';
import { type CanonicalDoc, newGestureId } from '@/state';

import { GRAPH_FEATURES, hasGraphFeature } from '../graphFeatures';

export interface GraphEditOptions {
  /** Swallow the failure toast (callers that report themselves). */
  readonly quiet?: boolean;
  /** Open gesture the envelope joins. */
  readonly group?: GroupRef;
}

/**
 * The value of a graph ghost (`GhostSpec {kind: 'create', path: <graph pointer>}`):
 * what a pending structural edit adds and removes, drawn dashed / faded by
 * the canvas until the engine confirms it. One envelope carries one ghost,
 * so a gesture's whole structural diff travels in one value.
 */
export interface GraphGhostValue {
  readonly schema: 'luxgraph/graph-ghost@1';
  readonly addNodes: readonly Json[];
  readonly addEdges: readonly {
    readonly id: EntityId;
    readonly from: { readonly node: EntityId; readonly port: PortKeyDoc };
    readonly to: { readonly node: EntityId; readonly port: PortKeyDoc };
  }[];
  readonly removeNodes: readonly EntityId[];
  readonly removeEdges: readonly EntityId[];
}

/** Parses a ghost value written by {@link applyGraphEdits} (null for other ghosts). */
/** A ghost edge port: `PortKeyDoc` as `ghostOf` stores it, or wire `PortKey` JSON. */
function ghostPort(v: unknown): PortKeyDoc | null {
  if (typeof v !== 'object' || v === null) return null;
  const r = v as Readonly<Record<string, unknown>>;
  const dir = r['dir'];
  const key = r['key'];
  if ((dir === 'out' || dir === 'in' || dir === 'param') && typeof key === 'string') return { dir, key };
  return parsePortKey(v);
}

export function parseGraphGhost(value: unknown): GraphGhostValue | null {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return null;
  const r = value as Readonly<Record<string, unknown>>;
  if (r['schema'] !== 'luxgraph/graph-ghost@1') return null;
  const arr = (k: string): readonly unknown[] => {
    const v = r[k];
    return Array.isArray(v) ? (v as readonly unknown[]) : [];
  };
  const ids = (k: string): EntityId[] => arr(k).filter((x): x is string => typeof x === 'string');
  const addEdges: GraphGhostValue['addEdges'][number][] = [];
  for (const e of arr('addEdges')) {
    if (typeof e !== 'object' || e === null) continue;
    const er = e as Readonly<Record<string, unknown>>;
    const from = er['from'] as Readonly<Record<string, unknown>> | undefined;
    const to = er['to'] as Readonly<Record<string, unknown>> | undefined;
    const fp = ghostPort(from?.['port']);
    const tp = ghostPort(to?.['port']);
    const fn = from?.['node'];
    const tn = to?.['node'];
    if (typeof er['id'] !== 'string' || fp === null || tp === null || typeof fn !== 'string' || typeof tn !== 'string')
      continue;
    addEdges.push({ id: er['id'], from: { node: fn, port: fp }, to: { node: tn, port: tp } });
  }
  return {
    schema: 'luxgraph/graph-ghost@1',
    addNodes: arr('addNodes') as readonly Json[],
    addEdges,
    removeNodes: ids('removeNodes'),
    removeEdges: ids('removeEdges'),
  };
}

/** The structural part of a batch of edits as a ghost value (null when there is none). */
export function ghostOf(edits: readonly LocalEdit[]): GraphGhostValue | null {
  const addNodes: Json[] = [];
  const addEdges: GraphGhostValue['addEdges'][number][] = [];
  const removeNodes: EntityId[] = [];
  const removeEdges: EntityId[] = [];
  for (const e of edits) {
    if (e.kind === 'add_node') addNodes.push(e.node);
    else if (e.kind === 'connect') addEdges.push(e.edge);
    else if (e.kind === 'remove_nodes') removeNodes.push(...e.nodes);
    else if (e.kind === 'disconnect') removeEdges.push(e.edge);
  }
  if (addNodes.length + addEdges.length + removeNodes.length + removeEdges.length === 0) return null;
  return { schema: 'luxgraph/graph-ghost@1', addNodes, addEdges, removeNodes, removeEdges };
}

type DraftRecord = Record<string, unknown>;

function rec(v: unknown): DraftRecord | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as DraftRecord) : null;
}

/** The graph object of a target inside a draft (null when any level is missing). */
function draftGraph(draft: Draft<CanonicalDoc>, target: GraphTarget): DraftRecord | null {
  let g = rec(rec((draft as unknown as DraftRecord)['graphs'])?.[target.root]);
  for (const host of target.chain) {
    const node = rec(rec(g?.['nodes'])?.[host]);
    g = rec(rec(node?.['subgraph'])?.['Inline']);
  }
  return g;
}

/** True for edits that are predicted locally (07 §4.5 whitelist). */
function isPredicted(e: LocalEdit): boolean {
  return e.kind === 'move_nodes' || e.kind === 'set_param' || e.kind === 'set_bypass' || e.kind === 'set_label';
}

/** Applies the predicted (whitelisted) edits of a batch to a draft. */
export function predictEdits(draft: Draft<CanonicalDoc>, target: GraphTarget, edits: readonly LocalEdit[]): void {
  const g = draftGraph(draft, target);
  const nodes = rec(g?.['nodes']);
  if (nodes === null) return;
  for (const e of edits) {
    switch (e.kind) {
      case 'move_nodes':
        for (const m of e.moves) {
          const n = rec(nodes[m.node]);
          if (n !== null) n['pos'] = [m.pos[0], m.pos[1]];
        }
        break;
      case 'set_param': {
        const n = rec(nodes[e.node]);
        if (n === null) break;
        let params = rec(n['params']);
        if (params === null) {
          params = {};
          n['params'] = params;
        }
        if (e.value === null) Reflect.deleteProperty(params, e.param);
        else params[e.param] = e.value;
        break;
      }
      case 'set_bypass': {
        const n = rec(nodes[e.node]);
        if (n !== null) n['bypass'] = e.bypass;
        break;
      }
      case 'set_label': {
        const n = rec(nodes[e.node]);
        if (n !== null) n['label'] = e.label;
        break;
      }
      case 'add_node':
      case 'remove_nodes':
      case 'connect':
      case 'disconnect':
        break;
    }
  }
}

/** Sends `edits` on `target` as one undoable envelope labelled `label`. */
export async function applyGraphEdits(
  services: ShellServices,
  target: GraphTarget,
  outer: GraphDoc,
  edits: readonly LocalEdit[],
  label: string,
  opts?: GraphEditOptions,
): Promise<boolean> {
  if (edits.length === 0) return true;
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'graph:offline' });
    return false;
  }
  let commands;
  try {
    commands = editAt(target, outer, edits, { nativeAt: hasGraphFeature(services, GRAPH_FEATURES.at) });
  } catch (err) {
    // A local rewrite that cannot apply (a node vanished under the gesture): nothing was sent.
    if (opts?.quiet !== true) reportFailure(services.toasts, err, label);
    return false;
  }
  if (commands.length === 0) return true;
  const predicted = edits.some(isPredicted);
  const ghost = ghostOf(edits);
  try {
    await sync.submit({
      commands,
      label,
      ...(predicted
        ? {
            predict: (d: Draft<CanonicalDoc>) => {
              predictEdits(d, target, edits);
            },
          }
        : {}),
      ...(ghost === null ? {} : { ghost: { kind: 'create', path: graphPointer(target), value: ghost } }),
      ...(opts?.group === undefined ? {} : { group: opts.group }),
    });
    return true;
  } catch (err) {
    if (opts?.quiet !== true) reportFailure(services.toasts, err, label);
    return false;
  }
}

/** An open edit gesture: grouped envelopes, one undo entry on `end(true)`. */
export interface GraphGesture {
  readonly send: (edits: readonly LocalEdit[]) => Promise<boolean>;
  readonly end: (commit: boolean) => Promise<void>;
}

export async function beginGraphGesture(
  services: ShellServices,
  target: GraphTarget,
  outer: () => GraphDoc,
  label: string,
): Promise<GraphGesture | null> {
  const client = services.host.connection?.client;
  if (client === undefined) return null;
  const id = newGestureId();
  try {
    await client.request('gesture.begin', { gesture: id, paths: [] });
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return null;
  }
  let ended = false;
  return {
    send: (edits) =>
      ended
        ? Promise.resolve(false)
        : applyGraphEdits(services, target, outer(), edits, label, { group: { gesture: id } }),
    end: async (commit) => {
      if (ended) return;
      ended = true;
      try {
        await client.request('gesture.end', { gesture: id, commit });
      } catch (err) {
        reportFailure(services.toasts, err, commit ? label : `Cancel ${label.toLowerCase()}`);
      }
    },
  };
}

/**
 * Sends server-derived graph ops (group into subgraph, explode, materialize)
 * as one envelope with a spinner ghost on `spinnerPath` until confirmed
 * (07 §4.5). `at` addresses an inline subgraph (feature `graph.at.v1`).
 */
export async function sendGraphOps(
  services: ShellServices,
  ops: readonly GraphOp[],
  label: string,
  spinnerPath: string,
  at: readonly EntityId[] = [],
): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'graph:offline' });
    return false;
  }
  try {
    await sync.submit({
      commands: ops.map((op) => graphCommandAt(op, at)),
      label,
      ghost: { kind: 'spinner', path: spinnerPath },
    });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return false;
  }
}
