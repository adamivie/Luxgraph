/**
 * The canvas scene (pure): the nodes and edges to draw — the graph as viewed
 * plus the pending ghost diff (07 §4.5) — with their deterministic geometry,
 * cached per node object so an unchanged node keeps its geometry identity
 * (cards and the spatial index skip it).
 *
 * Owner: canvas agent.
 */

import {
  type EdgeDoc,
  type EntityId,
  type GraphDoc,
  type InterfacePortDoc,
  type NodeCatalogue,
  type NodeDoc,
  readNodeJson,
} from '@/model';

import { type GraphGhostValue } from '../commands/graphEdits';
import { type Lod } from '../graphEditorStore';
import { nodeGeometry, type NodeGeometry } from './nodeGeometry';

export type GhostMark = 'create' | 'remove';

export interface Scene {
  readonly nodes: ReadonlyMap<EntityId, NodeDoc>;
  readonly edges: readonly EdgeDoc[];
  readonly incident: ReadonlyMap<EntityId, readonly EdgeDoc[]>;
  readonly geometry: ReadonlyMap<EntityId, NodeGeometry>;
  readonly ghostNodes: ReadonlyMap<EntityId, GhostMark>;
  readonly ghostEdges: ReadonlyMap<EntityId, GhostMark>;
  /** Connected port keys per node (`dir:key`). */
  readonly connected: ReadonlyMap<EntityId, ReadonlySet<string>>;
}

const EMPTY_EDGES: readonly EdgeDoc[] = [];
const EMPTY_SET: ReadonlySet<string> = new Set();

interface GeometryEntry {
  readonly key: string;
  readonly descriptor: unknown;
  readonly iface: unknown;
  readonly geometry: NodeGeometry;
}

const geometryCache = new WeakMap<NodeDoc, GeometryEntry>();
const connectedCache = new WeakMap<NodeDoc, { readonly sig: string; readonly set: ReadonlySet<string> }>();

/** Library interfaces by graph id (linked subgraph hosts show the library's ports). */
export type InterfaceLookup = (
  library: EntityId,
) => { readonly inputs: readonly InterfacePortDoc[]; readonly outputs: readonly InterfacePortDoc[] } | null;

function geometryOf(
  node: NodeDoc,
  catalogue: NodeCatalogue,
  incident: readonly EdgeDoc[],
  lod: Lod,
  collapsed: boolean,
  interfaces: InterfaceLookup,
): NodeGeometry {
  const descriptor = catalogue.get(node.ty);
  const iface = node.subgraph?.kind === 'linked' ? interfaces(node.subgraph.library) : null;
  const key = `${lod}|${String(collapsed)}|${incident.map((e) => e.id).join(',')}`;
  const hit = geometryCache.get(node);
  if (hit?.key === key && hit.descriptor === descriptor && hit.iface === iface) return hit.geometry;
  const geometry = nodeGeometry(node, descriptor, incident, lod, collapsed, { interface: iface });
  geometryCache.set(node, { key, descriptor, iface, geometry });
  return geometry;
}

/** Builds the scene of `graph` with the pending ghost diff applied for display. */
export function buildScene(
  graph: GraphDoc,
  catalogue: NodeCatalogue,
  lod: Lod,
  ghost: GraphGhostValue | null,
  interfaces: InterfaceLookup,
): Scene {
  const nodes = new Map<EntityId, NodeDoc>(graph.nodes);
  const ghostNodes = new Map<EntityId, GhostMark>();
  const ghostEdges = new Map<EntityId, GhostMark>();
  const edges: EdgeDoc[] = [...graph.edges.values()];
  if (ghost !== null) {
    for (const raw of ghost.addNodes) {
      const n = readNodeJson(raw);
      if (n === null || nodes.has(n.id)) continue;
      nodes.set(n.id, n);
      ghostNodes.set(n.id, 'create');
    }
    for (const id of ghost.removeNodes) if (nodes.has(id) && !ghostNodes.has(id)) ghostNodes.set(id, 'remove');
    for (const id of ghost.removeEdges) if (graph.edges.has(id)) ghostEdges.set(id, 'remove');
    for (const e of ghost.addEdges) {
      if (graph.edges.has(e.id) || !nodes.has(e.from.node) || !nodes.has(e.to.node)) continue;
      edges.push(e);
      ghostEdges.set(e.id, 'create');
    }
  }
  const incident = new Map<EntityId, EdgeDoc[]>();
  const connected = new Map<EntityId, Set<string>>();
  const add = (node: EntityId, e: EdgeDoc, port: string): void => {
    let list = incident.get(node);
    if (list === undefined) {
      list = [];
      incident.set(node, list);
    }
    list.push(e);
    let set = connected.get(node);
    if (set === undefined) {
      set = new Set();
      connected.set(node, set);
    }
    set.add(port);
  };
  for (const e of edges) {
    add(e.from.node, e, `${e.from.port.dir}:${e.from.port.key}`);
    if (e.to.node !== e.from.node) add(e.to.node, e, `${e.to.port.dir}:${e.to.port.key}`);
    else connected.get(e.to.node)?.add(`${e.to.port.dir}:${e.to.port.key}`);
  }
  // Keep the previous set object when a node's connections did not change (card memo).
  const stableConnected = new Map<EntityId, ReadonlySet<string>>();
  for (const [id, set] of connected) {
    const n = nodes.get(id);
    if (n === undefined) continue;
    const sig = [...set].sort().join('|');
    const hit = connectedCache.get(n);
    if (hit?.sig === sig) stableConnected.set(id, hit.set);
    else {
      connectedCache.set(n, { sig, set });
      stableConnected.set(id, set);
    }
  }
  const collapsed = new Set(graph.ui.collapsed);
  const geometry = new Map<EntityId, NodeGeometry>();
  for (const [id, n] of nodes)
    geometry.set(id, geometryOf(n, catalogue, incident.get(id) ?? EMPTY_EDGES, lod, collapsed.has(id), interfaces));
  return { nodes, edges, incident, geometry, ghostNodes, ghostEdges, connected: stableConnected };
}

/** Connected port keys of a node (stable empty set when none). */
export function connectedOf(scene: Scene, node: EntityId): ReadonlySet<string> {
  return scene.connected.get(node) ?? EMPTY_SET;
}
