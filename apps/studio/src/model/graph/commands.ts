/**
 * `GraphCommand` (02 §4.7; `lux-commands::command::GraphCommand`, internally
 * tagged by `op`, snake_case) and the builders the node editor sends. The
 * generated `Command` type carries graph args as `unknown`; this module is the
 * typed mirror.
 *
 * Graph commands address document graphs only. Edits inside an **inline**
 * subgraph are expressed as one `set_subgraph` on the outermost host carrying
 * the rewritten inline graph ({@link editAt}); docs/dev/M1c-B2-node-editor.md
 * §3.6 records this as an engine gap with the exact command shape that would
 * remove the rewrite.
 *
 * Every gesture is one envelope (one undo entry, 01 §6.5): builders return
 * command lists the caller sends together.
 *
 * Owner: canvas agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type Command } from '@/net';

import { type EntityId, type Json, type Vec2 } from '../json';
import { type GraphDoc, type GraphTarget, type PortKeyDoc } from './doc';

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
  | { readonly op: 'set_shader_source'; readonly graph: EntityId; readonly node: EntityId; readonly source: string };

/** Wraps a graph op in the generic command envelope item (`{kind: "graph", args}`). */
export function graphCommand(_op: GraphOp): Command {
  throw new Error('owner: canvas agent');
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

/**
 * Wire commands for `edits` applied, in order, to the graph `target` points
 * at. `outer` is the document graph (`target.root`) as currently read; for an
 * inline target the edits are applied to a copy of the inner graph JSON and
 * emitted as one `set_subgraph` on `target.chain[0]` (nested levels rebuilt).
 * Labels use the generic `set` on the node's `label` pointer.
 */
export function editAt(_target: GraphTarget, _outer: GraphDoc, _edits: readonly LocalEdit[]): readonly Command[] {
  throw new Error('owner: canvas agent');
}

/** Pure application of local edits to a graph JSON (used by {@link editAt} and by predictions). */
export function applyLocalEdits(
  _graph: Readonly<Record<string, Json>>,
  _edits: readonly LocalEdit[],
): Readonly<Record<string, Json>> {
  throw new Error('owner: canvas agent');
}

/** Node JSON for `add_node` (`params` only holds non-default values). */
export function nodeJson(_args: {
  readonly id: EntityId;
  readonly ty: string;
  readonly pos: Vec2;
  readonly params?: Readonly<Record<string, Json>>;
  readonly label?: string | null;
}): Json {
  throw new Error('owner: canvas agent');
}

/** Edge JSON for `connect`. */
export function edgeJson(_args: {
  readonly id: EntityId;
  readonly from: { readonly node: EntityId; readonly port: PortKeyDoc };
  readonly to: { readonly node: EntityId; readonly port: PortKeyDoc };
}): Json {
  throw new Error('owner: canvas agent');
}
