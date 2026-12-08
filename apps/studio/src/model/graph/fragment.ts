/**
 * Graph fragments: copy / paste / duplicate and delete-with-reconnect
 * planning (07 §8 editor gestures). Pure: the canvas turns a plan into
 * `LocalEdit`s and sends them as one envelope (one undo entry). IDs of pasted
 * nodes and edges are client-minted ULIDs (01 §6.1 rule 3), so the ghost and
 * the confirmed entity share an id.
 *
 * Owner: canvas agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type EntityId, type Json, type Vec2 } from '../json';
import { type LocalEdit } from './commands';
import { type EdgeDoc, type GraphDoc, parsePortKey, type PortKeyDoc } from './doc';
import { classifyDrop, type PortType } from './types';

/** Clipboard MIME of a fragment (system clipboard JSON, `luxgraph/fragment@1`). */
export const FRAGMENT_MIME = 'application/x-luxgraph-fragment+json';

/** A copied set of nodes and the edges between them (positions relative to the fragment's top-left). */
export interface GraphFragment {
  readonly schema: 'luxgraph/fragment@1';
  /** Node JSON with positions relative to the fragment origin. */
  readonly nodes: readonly Json[];
  /** Edges whose both ends are in `nodes`. */
  readonly edges: readonly Json[];
  /** Source graph kind, so pasting a Content-only node into an Effect graph can warn. */
  readonly sourceKind: string;
}

/** The fragment of `nodes` (edges to nodes outside the set are dropped). */
export function copyFragment(graph: GraphDoc, nodes: readonly EntityId[]): GraphFragment {
  const ids = new Set(nodes.filter((id) => graph.nodes.has(id)));
  const rawNodes = recordOf(graph.raw['nodes']);
  let minX = Number.POSITIVE_INFINITY;
  let minY = Number.POSITIVE_INFINITY;
  for (const id of ids) {
    const n = graph.nodes.get(id);
    if (n === undefined) continue;
    minX = Math.min(minX, n.pos[0]);
    minY = Math.min(minY, n.pos[1]);
  }
  const outNodes: Json[] = [];
  for (const id of ids) {
    const n = graph.nodes.get(id);
    const raw = rawNodes[id];
    if (n === undefined || !isRecord(raw)) continue;
    outNodes.push({ ...raw, id, pos: [n.pos[0] - minX, n.pos[1] - minY] });
  }
  const rawEdges = recordOf(graph.raw['edges']);
  const outEdges: Json[] = [];
  for (const e of graph.edges.values()) {
    const raw = rawEdges[e.id];
    if (ids.has(e.from.node) && ids.has(e.to.node) && raw !== undefined) outEdges.push(raw);
  }
  return { schema: 'luxgraph/fragment@1', nodes: outNodes, edges: outEdges, sourceKind: graph.kind };
}

/** Parses clipboard text into a fragment (null when it is not one). */
export function parseFragment(text: string): GraphFragment | null {
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof json !== 'object' || json === null || Array.isArray(json)) return null;
  const r = json as Readonly<Record<string, unknown>>;
  if (r['schema'] !== 'luxgraph/fragment@1' || !Array.isArray(r['nodes']) || !Array.isArray(r['edges'])) return null;
  const nodes = (r['nodes'] as readonly unknown[]).filter(
    (n): n is Json => isJsonValue(n) && isRecord(n) && typeof n['id'] === 'string' && typeof n['ty'] === 'string',
  );
  if (nodes.length !== r['nodes'].length) return null;
  const edges = (r['edges'] as readonly unknown[]).filter((e): e is Json => isJsonValue(e) && edgeOf(e) !== null);
  if (edges.length !== r['edges'].length) return null;
  return {
    schema: 'luxgraph/fragment@1',
    nodes,
    edges,
    sourceKind: typeof r['sourceKind'] === 'string' ? r['sourceKind'] : 'Content',
  };
}

/**
 * Edits that paste `fragment` at `at` (world coordinates) with fresh ids from
 * `mint`; returns the new node ids too (they become the selection).
 */
export function pasteEdits(
  fragment: GraphFragment,
  at: Vec2,
  mint: () => EntityId,
): { readonly edits: readonly LocalEdit[]; readonly nodes: readonly EntityId[] } {
  const map = new Map<EntityId, EntityId>();
  for (const n of fragment.nodes) if (isRecord(n) && typeof n['id'] === 'string') map.set(n['id'], mint());
  const edits: LocalEdit[] = [];
  const created: EntityId[] = [];
  for (const n of fragment.nodes) {
    if (!isRecord(n) || typeof n['id'] !== 'string') continue;
    const id = map.get(n['id']);
    if (id === undefined) continue;
    const pos = n['pos'];
    const px = Array.isArray(pos) && typeof pos[0] === 'number' ? pos[0] : 0;
    const py = Array.isArray(pos) && typeof pos[1] === 'number' ? pos[1] : 0;
    const node: Record<string, Json> = { ...n, id, pos: [at[0] + px, at[1] + py] };
    const sub = n['subgraph'];
    if (isRecord(sub) && isRecord(sub['Inline'])) node['subgraph'] = { Inline: remintGraph(sub['Inline'], mint) };
    edits.push({ kind: 'add_node', node });
    created.push(id);
  }
  for (const raw of fragment.edges) {
    const e = edgeOf(raw);
    if (e === null) continue;
    const from = map.get(e.from.node);
    const to = map.get(e.to.node);
    if (from === undefined || to === undefined) continue;
    edits.push({
      kind: 'connect',
      edge: { id: mint(), from: { node: from, port: e.from.port }, to: { node: to, port: e.to.port } },
    });
  }
  return { edits, nodes: created };
}

/**
 * Delete with reconnect (Ctrl/Cmd+Backspace): removes `nodes` and bridges each
 * removed chain from its upstream source to its downstream inputs when the
 * types still connect (`typeOf` gives resolved types; `exact`/`promote`/`auto`
 * drops only). Plain Delete passes `reconnect: false`.
 */
export function deleteEdits(
  graph: GraphDoc,
  nodes: readonly EntityId[],
  opts: {
    readonly reconnect: boolean;
    readonly mint: () => EntityId;
    readonly typeOf: (node: EntityId, dir: 'in' | 'out', port: string) => PortType | null;
  },
): readonly LocalEdit[] {
  const gone = new Set(nodes.filter((id) => graph.nodes.has(id)));
  if (gone.size === 0) return [];
  const edits: LocalEdit[] = [{ kind: 'remove_nodes', nodes: [...gone] }];
  if (!opts.reconnect) return edits;
  const edges = [...graph.edges.values()];
  // The primary input edge of each removed node: its first `In` edge in document order.
  const primaryIn = new Map<EntityId, EdgeDoc>();
  for (const e of edges) if (e.to.port.dir === 'in' && !primaryIn.has(e.to.node)) primaryIn.set(e.to.node, e);
  const upstream = (node: EntityId): { readonly node: EntityId; readonly port: PortKeyDoc } | null => {
    const seen = new Set<EntityId>();
    let cur = node;
    for (;;) {
      if (seen.has(cur)) return null;
      seen.add(cur);
      const e = primaryIn.get(cur);
      if (e === undefined) return null;
      if (!gone.has(e.from.node)) return e.from;
      cur = e.from.node;
    }
  };
  const bridged = new Set<string>();
  for (const e of edges) {
    if (!gone.has(e.from.node) || gone.has(e.to.node)) continue;
    const src = upstream(e.from.node);
    if (src === null) continue;
    const key = `${e.to.node}|${e.to.port.dir}|${e.to.port.key}`;
    if (bridged.has(key)) continue;
    const from = opts.typeOf(src.node, 'out', src.port.key);
    const to = opts.typeOf(e.to.node, 'in', e.to.port.key);
    if (from === null || to === null) continue;
    const drop = classifyDrop(from, to);
    if (drop.kind !== 'exact' && drop.kind !== 'promote' && drop.kind !== 'auto') continue;
    bridged.add(key);
    edits.push({ kind: 'connect', edge: { id: opts.mint(), from: src, to: e.to } });
  }
  return edits;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

type JsonRecord = Readonly<Record<string, Json>>;

function isRecord(v: unknown): v is JsonRecord {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function isJsonValue(v: unknown): v is Json {
  if (v === null || typeof v === 'boolean' || typeof v === 'string') return true;
  if (typeof v === 'number') return Number.isFinite(v);
  if (Array.isArray(v)) return v.every(isJsonValue);
  if (isRecord(v)) return Object.values(v).every(isJsonValue);
  return false;
}

function recordOf(v: unknown): JsonRecord {
  return isRecord(v) ? v : {};
}

function arrayOf(v: Json | undefined): readonly Json[] {
  return Array.isArray(v) ? (v as readonly Json[]) : [];
}

interface FragmentEdge {
  readonly from: { readonly node: EntityId; readonly port: PortKeyDoc };
  readonly to: { readonly node: EntityId; readonly port: PortKeyDoc };
}

function edgeOf(v: unknown): FragmentEdge | null {
  if (!isRecord(v)) return null;
  const from = v['from'];
  const to = v['to'];
  if (!isRecord(from) || !isRecord(to) || typeof from['node'] !== 'string' || typeof to['node'] !== 'string')
    return null;
  const fp = parsePortKey(from['port']);
  const tp = parsePortKey(to['port']);
  return fp === null || tp === null
    ? null
    : { from: { node: from['node'], port: fp }, to: { node: to['node'], port: tp } };
}

/**
 * A copy of an inline graph JSON with every graph, node and edge id re-minted
 * (the engine requires document-unique ids, 01 §6.1 D2), references inside it
 * (edges, exposed targets, preset addresses and scopes) remapped, nested
 * inline subgraphs included.
 */
export function remintGraph(graph: JsonRecord, mint: () => EntityId): JsonRecord {
  const map = new Map<EntityId, EntityId>();
  const nodesIn = recordOf(graph['nodes']);
  for (const id of Object.keys(nodesIn)) map.set(id, mint());
  const ref = (id: Json | undefined): Json => (typeof id === 'string' ? (map.get(id) ?? id) : (id ?? null));
  const nodes: Record<string, Json> = {};
  for (const [id, raw] of Object.entries(nodesIn)) {
    const nid = map.get(id) ?? id;
    if (!isRecord(raw)) continue;
    const node: Record<string, Json> = { ...raw, id: nid };
    const sub = raw['subgraph'];
    if (isRecord(sub) && isRecord(sub['Inline'])) node['subgraph'] = { Inline: remintGraph(sub['Inline'], mint) };
    nodes[nid] = node;
  }
  const edges: Record<string, Json> = {};
  for (const raw of Object.values(recordOf(graph['edges']))) {
    if (!isRecord(raw)) continue;
    const eid = mint();
    const from = recordOf(raw['from']);
    const to = recordOf(raw['to']);
    edges[eid] = { ...raw, id: eid, from: { ...from, node: ref(from['node']) }, to: { ...to, node: ref(to['node']) } };
  }
  const out: Record<string, Json> = { ...graph, id: mint(), nodes, edges };
  const exposed = graph['exposed'];
  if (isRecord(exposed)) {
    const ex: Record<string, Json> = {};
    for (const [k, p] of Object.entries(exposed)) {
      if (!isRecord(p)) continue;
      const targets = arrayOf(p['targets']).map((t) => (isRecord(t) ? { ...t, node: ref(t['node']) } : t));
      ex[k] = { ...p, targets };
    }
    out['exposed'] = ex;
  }
  const presets = graph['presets'];
  if (isRecord(presets)) {
    const pr: Record<string, Json> = {};
    for (const [k, p] of Object.entries(presets)) {
      if (!isRecord(p)) continue;
      const scope = p['scope'];
      const remapped =
        isRecord(scope) && Array.isArray(scope['Nodes']) ? { Nodes: arrayOf(scope['Nodes']).map((n) => ref(n)) } : null;
      const values = arrayOf(p['values']).map((v) => {
        if (!isRecord(v)) return v;
        const addr = recordOf(v['addr']);
        const node = addr['Node'];
        return isRecord(node) ? { ...v, addr: { Node: { ...node, node: ref(node['node']) } } } : v;
      });
      pr[k] = remapped === null ? { ...p, values } : { ...p, scope: remapped, values };
    }
    out['presets'] = pr;
  }
  return out;
}
