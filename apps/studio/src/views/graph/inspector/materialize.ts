/**
 * "Materialize" of an auto-converted wire (07 §8.4, 02 §3.6): the converter
 * chain the compiler inserts on the edge becomes real nodes, one undo entry
 * labelled "Materialize converter".
 *
 * With the negotiated feature `graph.materialize.v1` (M1c-C1 X2) the editor
 * sends `materialize_converter {graph, edge}` (with `at` inside an inline
 * subgraph): the engine computes the chain with the compiler's own pass and
 * gives the nodes the hidden converters' derived ids, so converter state
 * (an edge detector's previous bit, a smoother's history) carries over.
 * Against an older engine the B2 path stays: `disconnect`, then `add_node`
 * per chain step with fresh ids and the `connect`s, laid out between the ends
 * (converter state restarts, the B2 deviation).
 *
 * Owner: nodeeditor agent.
 */

import {
  AUTO_CONVERTERS,
  type AutoConverterName,
  type EdgeDoc,
  edgePointer,
  type EntityId,
  type GraphDoc,
  type GraphOp,
  type GraphTarget,
  type LocalEdit,
  newUlid,
  type NodeCatalogue,
  nodeJson,
  type PortKeyDoc,
} from '@/model';
import { type ShellServices } from '@/shell';

import { sendGraphOps } from '../commands/graphEdits';
import { GRAPH_FEATURES, hasGraphFeature } from '../graphFeatures';
import { sendEdits } from '../panels/editAccess';

/** The undo label of a materialize (both paths). */
export const MATERIALIZE_LABEL = 'Materialize converter';

/**
 * Edits replacing the auto conversion of `edge` by explicit converter nodes
 * (one per chain step, laid out between the two ends). Null when a converter
 * type is unknown to the catalogue. The path for engines without
 * `graph.materialize.v1`.
 */
/** Horizontal room one materialized converter card needs (canvas units; as the engine lays it out). */
const MATERIALIZE_SPACING = 240;
/** How far below the lower end a cramped chain is laid out. */
const MATERIALIZE_DROP = 320;

/**
 * Positions of `count` converter cards between the end positions `a` and `b`: on the wire when
 * there is room, else a row centred under it below both ends, so the cards never cover their
 * neighbours (the same layout as the engine's `materialize_converter`).
 */
export function materializedPositions(
  a: readonly [number, number],
  b: readonly [number, number],
  count: number,
): readonly (readonly [number, number])[] {
  const slots = count + 1;
  const room = Math.abs(b[0] - a[0]) >= MATERIALIZE_SPACING * slots;
  const mid = (a[0] + b[0]) / 2;
  return Array.from({ length: count }, (_, k) => {
    const i = k + 1;
    return room
      ? ([a[0] + ((b[0] - a[0]) * i) / slots, a[1] + ((b[1] - a[1]) * i) / slots] as const)
      : ([mid + MATERIALIZE_SPACING * (i - slots / 2), Math.max(a[1], b[1]) + MATERIALIZE_DROP] as const);
  });
}

export function materializeEdits(
  graph: GraphDoc,
  catalogue: NodeCatalogue,
  edge: EdgeDoc,
  chain: readonly AutoConverterName[],
  mint: () => EntityId = newUlid,
): readonly LocalEdit[] | null {
  const a = graph.nodes.get(edge.from.node)?.pos ?? [0, 0];
  const b = graph.nodes.get(edge.to.node)?.pos ?? [a[0] + 300, a[1]];
  const edits: LocalEdit[] = [{ kind: 'disconnect', edge: edge.id }];
  const positions = materializedPositions(a, b, chain.length);
  let prev: { node: EntityId; port: PortKeyDoc } = edge.from;
  for (const [i, name] of chain.entries()) {
    const ty = AUTO_CONVERTERS[name].nodeType;
    const d = catalogue.get(ty);
    const input = d?.inputs[0];
    const output = d?.outputs[0];
    if (input === undefined || output === undefined) return null;
    const id = mint();
    const pos = positions[i] ?? a;
    edits.push(
      { kind: 'add_node', node: nodeJson({ id, ty, pos: [pos[0], pos[1]] }) },
      { kind: 'connect', edge: { id: mint(), from: prev, to: { node: id, port: { dir: 'in', key: input.key } } } },
    );
    prev = { node: id, port: { dir: 'out', key: output.key } };
  }
  edits.push({ kind: 'connect', edge: { id: mint(), from: prev, to: edge.to } });
  return edits;
}

/**
 * Converters the consuming input applies itself: the compiler inserts no node for them, so
 * the engine has nothing to materialize (`lux_graph::autoconv::needs_node`: a frame input
 * rasterizes a colour field in place).
 */
const NODELESS: ReadonlySet<AutoConverterName> = new Set<AutoConverterName>(['Rasterize']);

/** Why the engine cannot materialize a node-less conversion (the wire inspector says it). */
export const NOTHING_TO_MATERIALIZE =
  'The input rasterizes the field itself: this wire has no converter node to materialize.';

/**
 * Why `chain` cannot be materialized (null: it can). `native`: the engine path, which only
 * materializes the converter nodes the compiler actually inserts.
 */
export function materializeBlocked(native: boolean, chain: readonly AutoConverterName[]): string | null {
  if (chain.length === 0) return 'This wire needs no converter node.';
  if (native && chain.every((c) => NODELESS.has(c))) return NOTHING_TO_MATERIALIZE;
  return null;
}

/** How a materialize is sent: the engine command, or the B2 local edits. */
export type MaterializePlan =
  | { readonly kind: 'native'; readonly op: GraphOp }
  | { readonly kind: 'edits'; readonly edits: readonly LocalEdit[] }
  | { readonly kind: 'unavailable'; readonly reason: string };

/** Chooses the materialize path for `edge` (`native` = the engine negotiated `graph.materialize.v1`). */
export function materializePlan(args: {
  readonly native: boolean;
  readonly target: GraphTarget;
  readonly graph: GraphDoc;
  readonly catalogue: NodeCatalogue;
  readonly edge: EdgeDoc;
  readonly chain: readonly AutoConverterName[];
  readonly mint?: () => EntityId;
}): MaterializePlan {
  const blocked = materializeBlocked(args.native, args.chain);
  if (blocked !== null) return { kind: 'unavailable', reason: blocked };
  if (args.native)
    return { kind: 'native', op: { op: 'materialize_converter', graph: args.target.root, edge: args.edge.id } };
  const edits = materializeEdits(args.graph, args.catalogue, args.edge, args.chain, args.mint);
  return edits === null
    ? { kind: 'unavailable', reason: 'A converter node type is unknown to this Studio.' }
    : { kind: 'edits', edits };
}

/** Sends the materialize of `edge` as one undo entry. Resolves false (already reported) on failure. */
export async function sendMaterialize(
  services: ShellServices,
  target: GraphTarget,
  graph: GraphDoc,
  catalogue: NodeCatalogue,
  edge: EdgeDoc,
  chain: readonly AutoConverterName[],
): Promise<boolean> {
  const plan = materializePlan({
    native: hasGraphFeature(services, GRAPH_FEATURES.materialize),
    target,
    graph,
    catalogue,
    edge,
    chain,
  });
  switch (plan.kind) {
    case 'native':
      return sendGraphOps(services, [plan.op], MATERIALIZE_LABEL, edgePointer(target, edge.id), target.chain);
    case 'edits':
      return sendEdits(services, target, plan.edits, MATERIALIZE_LABEL);
    case 'unavailable':
      services.toasts.push({
        severity: 'warn',
        message: `${MATERIALIZE_LABEL}: ${plan.reason}`,
        key: 'graph:materialize',
      });
      return false;
  }
}
