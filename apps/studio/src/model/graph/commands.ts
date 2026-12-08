/**
 * `GraphCommand` (02 §4.7; `lux-commands::command::GraphCommand`, internally
 * tagged by `op`, snake_case) and the builders the node editor sends. The
 * generated `Command` type carries graph args as `unknown`; this module is the
 * typed mirror.
 *
 * Graph commands address a document graph, and with the negotiated feature
 * `graph.at.v1` (M1c-C1 X1) an inline subgraph inside it through `at`, the
 * host chain ({@link graphCommandAt}). {@link editAt} emits those native ops;
 * against an older engine it falls back to one `set_subgraph` on the outermost
 * host carrying the rewritten inline graph (docs/dev/M1c-B2-node-editor.md
 * §3.6, the B2 engine gap X1).
 *
 * Every gesture is one envelope (one undo entry, 01 §6.5): builders return
 * command lists the caller sends together.
 *
 * Owner: canvas agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type Command } from '@/net';

import { type EntityId, type Json, type Vec2 } from '../json';
import { escapePointer, type GraphDoc, type GraphTarget, nodePointer, type PortKeyDoc, portKeyJson } from './doc';

export interface NodeMoveArg {
  readonly node: EntityId;
  readonly pos: Vec2;
}

/** The `GraphCommand` variants (field names as on the wire). */
export type GraphOp =
  | { readonly op: 'add_graph'; readonly graph: Json }
  | { readonly op: 'remove_graph'; readonly graph: EntityId }
  | {
      readonly op: 'replace_graph';
      readonly graph: Json;
      readonly order?: { readonly nodes: readonly EntityId[]; readonly edges: readonly EntityId[] };
    }
  | { readonly op: 'add_node'; readonly graph: EntityId; readonly node: Json; readonly index?: number }
  | { readonly op: 'remove_node'; readonly graph: EntityId; readonly node: EntityId }
  | { readonly op: 'remove_nodes'; readonly graph: EntityId; readonly nodes: readonly EntityId[] }
  | { readonly op: 'connect'; readonly graph: EntityId; readonly edge: Json; readonly index?: number }
  | { readonly op: 'disconnect'; readonly graph: EntityId; readonly edge: EntityId }
  | {
      readonly op: 'set_param';
      readonly graph: EntityId;
      readonly node: EntityId;
      readonly param: string;
      readonly value: Json | null;
    }
  | { readonly op: 'move_nodes'; readonly graph: EntityId; readonly moves: readonly NodeMoveArg[] }
  | { readonly op: 'set_bypass'; readonly graph: EntityId; readonly node: EntityId; readonly bypass: boolean }
  | { readonly op: 'set_subgraph'; readonly graph: EntityId; readonly node: EntityId; readonly subgraph: Json | null }
  | { readonly op: 'expose_param'; readonly graph: EntityId; readonly param: Json; readonly index?: number }
  | { readonly op: 'unexpose_param'; readonly graph: EntityId; readonly key: string }
  | {
      readonly op: 'group_into_subgraph';
      readonly graph: EntityId;
      readonly nodes: readonly EntityId[];
      readonly host?: EntityId;
      readonly name: string;
    }
  | { readonly op: 'explode_subgraph'; readonly graph: EntityId; readonly node: EntityId }
  | { readonly op: 'save_preset'; readonly graph: EntityId; readonly preset: Json; readonly index?: number }
  | { readonly op: 'delete_preset'; readonly graph: EntityId; readonly preset: EntityId }
  | { readonly op: 'recall_preset'; readonly graph: EntityId; readonly preset: EntityId }
  | {
      readonly op: 'apply_node_preset';
      readonly graph: EntityId;
      readonly node: EntityId;
      readonly values: Readonly<Record<string, Json | null>>;
    }
  | {
      readonly op: 'set_shader_source';
      readonly graph: EntityId;
      readonly node: EntityId;
      readonly source: string;
      /** Exact params other than `source` (absent: the engine reconciles, M1c-B1 §6). */
      readonly params?: Readonly<Record<string, Json>>;
    }
  | {
      // M1c-B3: the engine computes the type (`user.shader:<sha256>`) from `source`.
      readonly op: 'add_shader_node';
      readonly graph: EntityId;
      readonly id?: EntityId;
      readonly source: string;
      readonly pos: readonly [number, number];
      readonly params?: Readonly<Record<string, Json>>;
      readonly label?: string;
      readonly index?: number;
    }
  | {
      // M1c-C1 X2 (feature `graph.materialize.v1`): the auto-converter chain of `edge` becomes
      // real nodes with the compiler's derived ids, so converter state survives.
      readonly op: 'materialize_converter';
      readonly graph: EntityId;
      readonly edge: EntityId;
    };

/** Wraps a graph op in the generic command envelope item (`{kind: "graph", args}`). */
export function graphCommand(op: GraphOp): Command {
  return { kind: 'graph', args: op };
}

/**
 * A graph op addressed inside an inline subgraph (M1c-C1 X1, feature
 * `graph.at.v1`): `at` is the host chain inside `op.graph`, outermost first, as
 * a sibling member of `op` on the wire. An empty chain is the plain
 * {@link graphCommand} (the member is omitted, as the engine does).
 */
export function graphCommandAt(op: GraphOp, at: readonly EntityId[]): Command {
  return at.length === 0 ? graphCommand(op) : { kind: 'graph', args: { ...op, at: [...at] } };
}

/**
 * An edit of the graph a target points at, independent of where it lives:
 * the canvas expresses gestures in these, {@link editAt} turns them into wire
 * commands (native ops for a document graph, one `set_subgraph` rewrite for an
 * inline subgraph).
 */
export type LocalEdit =
  | { readonly kind: 'add_node'; readonly node: Json }
  | { readonly kind: 'remove_nodes'; readonly nodes: readonly EntityId[] }
  | {
      readonly kind: 'connect';
      readonly edge: {
        readonly id: EntityId;
        readonly from: { readonly node: EntityId; readonly port: PortKeyDoc };
        readonly to: { readonly node: EntityId; readonly port: PortKeyDoc };
      };
    }
  | { readonly kind: 'disconnect'; readonly edge: EntityId }
  | { readonly kind: 'set_param'; readonly node: EntityId; readonly param: string; readonly value: Json | null }
  | { readonly kind: 'move_nodes'; readonly moves: readonly NodeMoveArg[] }
  | { readonly kind: 'set_bypass'; readonly node: EntityId; readonly bypass: boolean }
  | { readonly kind: 'set_label'; readonly node: EntityId; readonly label: string | null };

/** How {@link editAt} addresses an inline subgraph target. */
export interface EditAtOptions {
  /**
   * The engine negotiated `graph.at.v1`: inline targets get the same native ops
   * as a document graph, addressed with `at` (one incremental compile of that
   * subgraph). False: the B2 `set_subgraph` rewrite (older engines).
   */
  readonly nativeAt: boolean;
}

/**
 * Wire commands for `edits` applied, in order, to the graph `target` points
 * at. `outer` is the document graph (`target.root`) as currently read. For an
 * inline target with `nativeAt` the native ops carry `at: target.chain`;
 * without it the edits are applied to a copy of the inner graph JSON and
 * emitted as one `set_subgraph` on `target.chain[0]` (nested levels rebuilt).
 * Labels use the generic `set` on the node's `label` pointer.
 */
export function editAt(
  target: GraphTarget,
  outer: GraphDoc,
  edits: readonly LocalEdit[],
  opts: EditAtOptions = { nativeAt: false },
): readonly Command[] {
  if (target.chain.length === 0 || opts.nativeAt) return edits.flatMap((e) => nativeCommands(target, e));
  const params = edits.filter((e): e is Extract<LocalEdit, { kind: 'set_param' }> => e.kind === 'set_param');
  if (params.length === edits.length) {
    return params.map((e): Command => ({
      kind: 'set',
      args: { path: `${nodePointer(target, e.node)}/params/${escapePointer(e.param)}`, value: e.value },
    }));
  }
  // Inline subgraph (engine gap X1): rewrite the innermost graph and rebuild every level up to the
  // outermost host, sent as one `set_subgraph` (one undo entry).
  const levels: Readonly<Record<string, Json>>[] = [outer.raw];
  for (const host of target.chain) {
    const parent = levels[levels.length - 1] ?? outer.raw;
    levels.push(inlineOf(parent, host));
  }
  let rebuilt = applyLocalEdits(levels[levels.length - 1] ?? outer.raw, edits);
  for (let depth = target.chain.length - 1; depth >= 1; depth -= 1) {
    const parent = levels[depth];
    const host = target.chain[depth];
    if (parent === undefined || host === undefined) throw new Error('unreachable');
    rebuilt = withInline(parent, host, rebuilt);
  }
  const first = target.chain[0];
  if (first === undefined) throw new Error('unreachable');
  return [graphCommand({ op: 'set_subgraph', graph: target.root, node: first, subgraph: { Inline: rebuilt } })];
}

/** Pure application of local edits to a graph JSON (used by {@link editAt} and by predictions). */
export function applyLocalEdits(
  graph: Readonly<Record<string, Json>>,
  edits: readonly LocalEdit[],
): Readonly<Record<string, Json>> {
  const nodes = new Map<string, Json>(Object.entries(recordOf(graph['nodes'])));
  const edges = new Map<string, Json>(Object.entries(recordOf(graph['edges'])));
  for (const e of edits) {
    switch (e.kind) {
      case 'add_node': {
        const n = canonicalNode(e.node);
        if (nodes.has(n.id)) throw new Error(`node ${n.id} already exists`);
        nodes.set(n.id, n.json);
        break;
      }
      case 'remove_nodes': {
        const gone = new Set(e.nodes);
        for (const id of e.nodes) {
          if (!nodes.has(id)) throw new Error(`node ${id} does not exist`);
          nodes.delete(id);
        }
        for (const [id, edge] of [...edges]) {
          const ends = edgeEnds(edge);
          if (ends !== null && (gone.has(ends.from) || gone.has(ends.to))) edges.delete(id);
        }
        break;
      }
      case 'connect': {
        const { edge } = e;
        if (!nodes.has(edge.from.node) || !nodes.has(edge.to.node))
          throw new Error(`edge ${edge.id} references a missing node`);
        if (edges.has(edge.id)) throw new Error(`edge ${edge.id} already exists`);
        const toKey = JSON.stringify(portKeyJson(edge.to.port));
        // One edge per input (02 I1): an existing edge into the same input is replaced.
        for (const [id, old] of [...edges]) {
          const ends = edgeEnds(old);
          if (ends !== null && ends.to === edge.to.node && ends.toPort === toKey) edges.delete(id);
        }
        edges.set(edge.id, edgeJson(edge));
        break;
      }
      case 'disconnect':
        if (!edges.has(e.edge)) throw new Error(`edge ${e.edge} does not exist`);
        edges.delete(e.edge);
        break;
      case 'set_param':
        nodes.set(
          e.node,
          updateNode(nodes, e.node, (n) => {
            const params = new Map<string, Json>(Object.entries(recordOf(n['params'])));
            if (e.value === null) params.delete(e.param);
            else params.set(e.param, e.value);
            return { ...n, params: Object.fromEntries(params) };
          }),
        );
        break;
      case 'move_nodes':
        for (const m of e.moves)
          nodes.set(
            m.node,
            updateNode(nodes, m.node, (n) => ({ ...n, pos: [m.pos[0], m.pos[1]] })),
          );
        break;
      case 'set_bypass':
        nodes.set(
          e.node,
          updateNode(nodes, e.node, (n) => ({ ...n, bypass: e.bypass })),
        );
        break;
      case 'set_label':
        nodes.set(
          e.node,
          updateNode(nodes, e.node, (n) => ({ ...n, label: e.label })),
        );
        break;
    }
  }
  return { ...graph, nodes: Object.fromEntries(nodes), edges: Object.fromEntries(edges) };
}

/** Node JSON for `add_node` (`params` only holds non-default values). */
export function nodeJson(args: {
  readonly id: EntityId;
  readonly ty: string;
  readonly pos: Vec2;
  readonly params?: Readonly<Record<string, Json>>;
  readonly label?: string | null;
}): Json {
  return {
    id: args.id,
    ty: args.ty,
    label: args.label ?? null,
    params: { ...(args.params ?? {}) },
    bypass: false,
    on_error: null,
    pos: [args.pos[0], args.pos[1]],
  };
}

/** Edge JSON for `connect`. */
export function edgeJson(args: {
  readonly id: EntityId;
  readonly from: { readonly node: EntityId; readonly port: PortKeyDoc };
  readonly to: { readonly node: EntityId; readonly port: PortKeyDoc };
}): Json {
  return {
    id: args.id,
    from: { node: args.from.node, port: portKeyJson(args.from.port) },
    to: { node: args.to.node, port: portKeyJson(args.to.port) },
  };
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

type JsonRecord = Readonly<Record<string, Json>>;

function isJsonRecord(v: Json | undefined): v is JsonRecord {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function recordOf(v: Json | undefined): JsonRecord {
  return isJsonRecord(v) ? v : {};
}

function canonicalNode(node: Json): { readonly id: EntityId; readonly json: JsonRecord } {
  if (!isJsonRecord(node) || typeof node['id'] !== 'string' || typeof node['ty'] !== 'string')
    throw new Error('add_node needs a node with an id and a type');
  const pos = node['pos'];
  return {
    id: node['id'],
    json: {
      label: null,
      params: {},
      bypass: false,
      on_error: null,
      ...node,
      pos: Array.isArray(pos) && pos.length === 2 ? pos : [0, 0],
    },
  };
}

function updateNode(nodes: ReadonlyMap<string, Json>, id: EntityId, fn: (n: JsonRecord) => JsonRecord): JsonRecord {
  const n = nodes.get(id);
  if (!isJsonRecord(n)) throw new Error(`node ${id} does not exist`);
  return fn(n);
}

function edgeEnds(edge: Json): { readonly from: string; readonly to: string; readonly toPort: string } | null {
  if (!isJsonRecord(edge)) return null;
  const from = edge['from'];
  const to = edge['to'];
  if (!isJsonRecord(from) || !isJsonRecord(to) || typeof from['node'] !== 'string' || typeof to['node'] !== 'string')
    return null;
  return { from: from['node'], to: to['node'], toPort: JSON.stringify(to['port'] ?? null) };
}

function inlineOf(graph: JsonRecord, host: EntityId): JsonRecord {
  const node = recordOf(recordOf(graph['nodes'])[host]);
  const inline = recordOf(node['subgraph'])['Inline'];
  if (!isJsonRecord(inline)) throw new Error(`node ${host} has no inline subgraph`);
  return inline;
}

function withInline(graph: JsonRecord, host: EntityId, inline: JsonRecord): JsonRecord {
  const nodes = recordOf(graph['nodes']);
  const node = recordOf(nodes[host]);
  return { ...graph, nodes: { ...nodes, [host]: { ...node, subgraph: { Inline: inline } } } };
}

/** The native wire commands of one local edit on the graph `target` points at (`at` = its host chain). */
function nativeCommands(target: GraphTarget, e: LocalEdit): readonly Command[] {
  const graph = target.root;
  const at = (op: GraphOp): Command => graphCommandAt(op, target.chain);
  switch (e.kind) {
    case 'add_node':
      return [at({ op: 'add_node', graph, node: e.node })];
    case 'remove_nodes':
      return e.nodes.length === 0 ? [] : [at({ op: 'remove_nodes', graph, nodes: e.nodes })];
    case 'connect':
      return [at({ op: 'connect', graph, edge: edgeJson(e.edge) })];
    case 'disconnect':
      return [at({ op: 'disconnect', graph, edge: e.edge })];
    case 'set_param':
      return [at({ op: 'set_param', graph, node: e.node, param: e.param, value: e.value })];
    case 'move_nodes':
      return e.moves.length === 0 ? [] : [at({ op: 'move_nodes', graph, moves: e.moves })];
    case 'set_bypass':
      return [at({ op: 'set_bypass', graph, node: e.node, bypass: e.bypass })];
    case 'set_label':
      return [
        {
          kind: 'set',
          args: { path: `${nodePointer(target, e.node)}/label`, value: e.label },
        },
      ];
  }
}

/** Short undo label of a batch of local edits ("Move 3 nodes", "Connect", "Delete 2 nodes"). */
export function editLabel(edits: readonly LocalEdit[]): string {
  const first = edits[0];
  if (first === undefined) return 'Edit graph';
  const plural = (n: number, noun: string): string => (n === 1 ? noun : `${String(n)} ${noun}s`);
  switch (first.kind) {
    case 'add_node':
      return `Add ${plural(edits.filter((e) => e.kind === 'add_node').length, 'node')}`;
    case 'remove_nodes':
      return `Delete ${plural(first.nodes.length, 'node')}`;
    case 'connect':
      return 'Connect';
    case 'disconnect':
      return 'Disconnect';
    case 'set_param':
      return `Set ${first.param}`;
    case 'move_nodes':
      return `Move ${plural(first.moves.length, 'node')}`;
    case 'set_bypass':
      return first.bypass ? 'Bypass node' : 'Enable node';
    case 'set_label':
      return 'Rename node';
  }
}
