/**
 * Mock graph queries and node taps for the node editor
 * (docs/dev/M1c-B2-node-editor.md §4.3, §9):
 *
 * - `graph.types`: every port of every node with its resolved type, from the
 *   generated descriptors. Type variables bind from the first connected input
 *   of the same variable (the engine's single inference pass, simplified);
 *   unbound variables resolve to `Frame` (lifted ones to `Scalar`).
 * - `graph.diagnostics`: `E0103` (required input not connected) per node,
 *   as `lux-graph` `compile.rs` reports it; bypassed nodes are skipped.
 * - `graph.node_types`: the built-in descriptors plus the graph's shader types
 *   (inline subgraphs included), reflected by `mockShader.ts` (M1c B3).
 * - `node_tap` streams: at most {@link NODE_TAP_SLOTS} across every session
 *   (`lux-engine` `NodeTapRegistry`, `NODE_SLOTS`), else `Busy` (-32011,
 *   retry after 1 s); every frame is a deterministic RGBA8 image (codec 1)
 *   or a 1×1 f32 scalar (codec 16) derived from the node id and frame seq.
 *
 * Owner: panels agent.
 */

import { NODE_DESCRIPTORS, type NodeDescriptor } from '../../src/gen/nodes';
import { type Json } from '../../src/model/json';
import { descriptorOf, SHADER_PREFIX } from './mockShader';

type Rec = Record<string, unknown>;

const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);

/** Engine-wide preview slots (`NODE_SLOTS`). */
export const NODE_TAP_SLOTS = 8;
/** `LuxError::Busy` → JSON-RPC code. */
export const BUSY_CODE = -32011;
/** RGBA8 codec id of a kind-3 image sub-header. */
const CODEC_RGBA8 = 1;
const CODEC_RGBA_F32 = 16;
const IMAGE_HEADER_LEN = 6;
/** Largest thumbnail the mock renders per side (the engine clamps the request too). */
const MAX_TAP_SIDE = 480;

const DESCRIPTORS: ReadonlyMap<string, NodeDescriptor> = new Map(NODE_DESCRIPTORS.map((d) => [d.ty, d]));

function graphOf(doc: Readonly<Record<string, unknown>>, id: unknown): Rec | null {
  const graphs = doc['graphs'];
  if (typeof id !== 'string' || !isRec(graphs)) return null;
  const g = graphs[id];
  return isRec(g) ? g : null;
}

interface EdgeEnd {
  readonly node: string;
  readonly port: string;
}

function portKey(port: unknown, side: 'In' | 'Out'): string | null {
  if (typeof port === 'string') return port;
  if (isRec(port) && typeof port[side] === 'string') return port[side];
  return null;
}

function edgesOf(graph: Rec): { readonly from: EdgeEnd; readonly to: EdgeEnd }[] {
  const edges = graph['edges'];
  if (!isRec(edges)) return [];
  const out: { from: EdgeEnd; to: EdgeEnd }[] = [];
  for (const e of Object.values(edges)) {
    if (!isRec(e) || !isRec(e['from']) || !isRec(e['to'])) continue;
    const fromNode = e['from']['node'];
    const toNode = e['to']['node'];
    const fromPort = portKey(e['from']['port'], 'Out');
    const toPort = portKey(e['to']['port'], 'In');
    if (typeof fromNode !== 'string' || typeof toNode !== 'string' || fromPort === null || toPort === null) continue;
    out.push({ from: { node: fromNode, port: fromPort }, to: { node: toNode, port: toPort } });
  }
  return out;
}

function nodesOf(graph: Rec): [string, Rec][] {
  const nodes = graph['nodes'];
  if (!isRec(nodes)) return [];
  return Object.entries(nodes).filter((e): e is [string, Rec] => isRec(e[1]));
}

type Spec = { readonly kind: 'exact'; readonly type: Json } | { readonly kind: 'var' | 'lifted'; readonly id: number };

function specOf(type: unknown): Spec {
  if (isRec(type)) {
    if ('Exact' in type) return { kind: 'exact', type: type['Exact'] as Json };
    const v = type['Var'];
    if (isRec(v) && typeof v['id'] === 'number') return { kind: 'var', id: v['id'] };
    const l = type['Lifted'];
    if (isRec(l) && typeof l['id'] === 'number') return { kind: 'lifted', id: l['id'] };
  }
  return { kind: 'exact', type: 'Frame' };
}

function rateOf(type: Json): 'control' | 'render' {
  return type === 'Scalar' || type === 'Bool' || type === 'Trigger' || type === 'Color' || type === 'Vec3'
    ? 'control'
    : 'render';
}

/** `graph.types` for graph `params.graph` (`GraphTypesResult`). */
export function graphTypes(doc: Readonly<Record<string, unknown>>, params: Rec, epoch: number): Json {
  const graph = graphOf(doc, params['graph']);
  if (graph === null) throw new Error(`unknown graph ${String(params['graph'])}`);
  const nodes = nodesOf(graph);
  const edges = edgesOf(graph);
  const outTypes = new Map<string, Json>();
  const ports: Json[] = [];
  const pending = new Set(nodes.map(([id]) => id));
  // Resolve sources first (passes until stable; cycles fall back to unbound variables).
  for (let pass = 0; pass <= nodes.length && pending.size > 0; pass += 1) {
    for (const [id, node] of nodes) {
      if (!pending.has(id)) continue;
      const desc = typeof node['ty'] === 'string' ? DESCRIPTORS.get(node['ty']) : undefined;
      const incoming = edges.filter((e) => e.to.node === id);
      const waiting = incoming.some((e) => pending.has(e.from.node) && e.from.node !== id);
      if (waiting && pass < nodes.length) continue;
      pending.delete(id);
      if (desc === undefined) continue;
      const bound = new Map<string, Json>();
      const inTypes = new Map<string, Json | null>();
      for (const p of desc.inputs) {
        const e = incoming.find((x) => x.to.port === p.key);
        const src = e === undefined ? undefined : outTypes.get(`${e.from.node}\u0000${e.from.port}`);
        inTypes.set(p.key, src ?? null);
        const s = specOf(p.type);
        if (s.kind !== 'exact' && src !== undefined && !bound.has(`${s.kind}${String(s.id)}`))
          bound.set(`${s.kind}${String(s.id)}`, src);
      }
      const resolve = (s: Spec): Json =>
        s.kind === 'exact'
          ? s.type
          : (bound.get(`${s.kind}${String(s.id)}`) ?? (s.kind === 'lifted' ? 'Scalar' : 'Frame'));
      for (const p of desc.inputs) {
        const t = resolve(specOf(p.type));
        ports.push({ node: id, port: p.key, dir: 'in', resolved: t, rate: rateOf(t), latency: 0 });
      }
      for (const p of desc.outputs) {
        const t = resolve(specOf(p.type));
        outTypes.set(`${id}\u0000${p.key}`, t);
        ports.push({ node: id, port: p.key, dir: 'out', resolved: t, rate: rateOf(t), latency: 0 });
      }
    }
  }
  return { epoch, ports };
}

/** `graph.diagnostics` for graph `params.graph` (`GraphDiagnosticsResult`). */
export function graphDiagnostics(doc: Readonly<Record<string, unknown>>, params: Rec, epoch: number): Json {
  const id = params['graph'];
  const graph = graphOf(doc, id);
  if (graph === null || typeof id !== 'string') throw new Error(`unknown graph ${String(id)}`);
  const edges = edgesOf(graph);
  const diagnostics: Json[] = [];
  const nodeLabel = (node: Record<string, unknown>, desc: { readonly label: string }): string =>
    typeof node['label'] === 'string' && node['label'].trim() !== '' ? node['label'] : desc.label;
  for (const [nodeId, node] of nodesOf(graph)) {
    if (node['bypass'] === true) continue;
    const desc = typeof node['ty'] === 'string' ? DESCRIPTORS.get(node['ty']) : undefined;
    if (desc === undefined) continue;
    for (const p of desc.inputs) {
      if (!p.required || edges.some((e) => e.to.node === nodeId && e.to.port === p.key)) continue;
      diagnostics.push({
        diagnostic: {
          severity: 'Error',
          code: 'E0103',
          // The engine's text (lux-graph compile.rs): the input, then the node by label or type.
          message: `required input "${p.key}" of "${nodeLabel(node, desc)}" (${desc.ty}) is not connected; node outputs black`,
          target: `/graphs/${id}/nodes/${nodeId}`,
          related: [],
          epoch,
        },
        fixes: [],
      });
    }
  }
  return { diagnostics };
}

/** Shader descriptors of a graph's `user.shader:` nodes (inline subgraphs included), deduplicated by type. */
function shaderTypes(graph: Rec, out: Map<string, Json>, depth = 0): void {
  if (depth > 16) return;
  const nodes = graph['nodes'];
  if (!isRec(nodes)) return;
  for (const n of Object.values(nodes)) {
    if (!isRec(n)) continue;
    const ty = n['ty'];
    const params = isRec(n['params']) ? n['params'] : {};
    if (
      typeof ty === 'string' &&
      ty.startsWith(SHADER_PREFIX) &&
      !out.has(ty) &&
      typeof params['source'] === 'string'
    ) {
      const d = descriptorOf(params['source']);
      if (d !== null) out.set(ty, d);
    }
    const sub = isRec(n['subgraph']) ? n['subgraph']['Inline'] : undefined;
    if (isRec(sub)) shaderTypes(sub, out, depth + 1);
  }
}

/**
 * `graph.node_types` (the engine's shape): the built-in descriptors plus the
 * graph's shader types (`mockShader.ts` reflection; a stored source that does
 * not reflect has no descriptor, like the engine's `E0701` case).
 */
export function graphNodeTypes(doc: Readonly<Record<string, unknown>>, params: Rec): Json {
  const g = params['graph'];
  const graph = g === undefined || g === null ? null : graphOf(doc, g);
  if (g !== undefined && g !== null && graph === null) throw new Error(`unknown graph ${JSON.stringify(g)}`);
  const user = new Map<string, Json>();
  if (graph !== null) shaderTypes(graph, user);
  return { types: [...(NODE_DESCRIPTORS as unknown as Json[]), ...user.values()], diagnostics: [] };
}

/** Answers one of the graph query methods, or null when `method` is not one. */
export function graphQuery(
  method: string,
  doc: Readonly<Record<string, unknown>>,
  params: unknown,
  epoch: number,
): Json | null {
  const p = isRec(params) ? params : {};
  switch (method) {
    case 'graph.types':
      return graphTypes(doc, p, epoch);
    case 'graph.diagnostics':
      return graphDiagnostics(doc, p, epoch);
    case 'graph.node_types':
      return graphNodeTypes(doc, p);
    default:
      return null;
  }
}

/** True when the slot table is full: a further `node_tap` open is refused as `Busy`. */
export function tapSlotsFull(openTaps: number): boolean {
  return openTaps >= NODE_TAP_SLOTS;
}

/** The `Busy` error data the engine replies with (`LuxError::Busy`). */
export const BUSY_DATA: Json = {
  code: 'Busy',
  retry_after_ms: 1000,
  // dev 11 (M1c-C1): the engine says which resource is exhausted.
  message: `all ${String(NODE_TAP_SLOTS)} preview slots are in use`,
};

function hash32(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i += 1) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h;
}

/** The requested thumbnail size of a `node_tap` stream (`preview: {thumb: [w, h]}`), else null (scalar). */
export function tapSize(params: unknown): readonly [number, number] | null {
  const preview = isRec(params) ? params['preview'] : undefined;
  if (!isRec(preview) || !Array.isArray(preview['thumb'])) return null;
  const [w, h] = preview['thumb'] as unknown[];
  if (typeof w !== 'number' || typeof h !== 'number') return null;
  const clamp = (v: number): number => Math.max(1, Math.min(MAX_TAP_SIDE, Math.round(v)));
  return [clamp(w), clamp(h)];
}

/**
 * The kind-3 payload of frame `seq` of a `node_tap` stream: a diagonal
 * gradient whose hue comes from the node id and whose phase advances with
 * `seq` (RGBA8), or a scalar ramp (1×1 f32) for scalar previews.
 */
export function tapFramePayload(params: unknown, seq: number): Uint8Array {
  const node = isRec(params) && typeof params['node'] === 'string' ? params['node'] : '';
  const h = hash32(node);
  const size = tapSize(params);
  if (size === null) {
    const out = new Uint8Array(IMAGE_HEADER_LEN + 16);
    const view = new DataView(out.buffer);
    view.setUint16(0, 1, true);
    view.setUint16(2, 1, true);
    view.setUint8(4, CODEC_RGBA_F32);
    const v = ((h % 1000) / 1000 + seq * 0.05) % 1;
    for (let i = 0; i < 4; i += 1) view.setFloat32(IMAGE_HEADER_LEN + i * 4, i === 3 ? 1 : v, true);
    return out;
  }
  const [w, hgt] = size;
  const out = new Uint8Array(IMAGE_HEADER_LEN + w * hgt * 4);
  const view = new DataView(out.buffer);
  view.setUint16(0, w, true);
  view.setUint16(2, hgt, true);
  view.setUint8(4, CODEC_RGBA8);
  view.setUint8(5, 0);
  const base = [h & 0xff, (h >>> 8) & 0xff, (h >>> 16) & 0xff];
  for (let y = 0; y < hgt; y += 1) {
    for (let x = 0; x < w; x += 1) {
      const t = ((x + y + seq * 4) % (w + hgt)) / (w + hgt);
      const o = IMAGE_HEADER_LEN + (y * w + x) * 4;
      out[o] = Math.round((base[0] ?? 0) * t);
      out[o + 1] = Math.round((base[1] ?? 0) * (1 - t));
      out[o + 2] = Math.round(((base[2] ?? 0) + 255 * t) / 2);
      out[o + 3] = 255;
    }
  }
  return out;
}

/** A graph with `count` connected nodes laid out on a grid (test 8: 12 visible nodes). */
export function largeDemoGraph(id: string, count: number): Json {
  const nodes: Record<string, Json> = {};
  const edges: Record<string, Json> = {};
  const chain = ['lux.fx.hue_shift@1', 'lux.fx.brightness@1'];
  for (let i = 0; i < count; i += 1) {
    const nid = `t${String(i + 1).padStart(2, '0')}`;
    const ty = i % 4 === 0 ? 'lux.gen.plasma@1' : (chain[i % 2] ?? 'lux.fx.brightness@1');
    nodes[nid] = {
      id: nid,
      ty,
      label: null,
      params: {},
      bypass: false,
      on_error: null,
      pos: [(i % 4) * 300, Math.floor(i / 4) * 240],
    };
    if (i % 4 !== 0) {
      const prev = `t${String(i).padStart(2, '0')}`;
      edges[`te${String(i)}`] = {
        id: `te${String(i)}`,
        from: { node: prev, port: { Out: 'out' } },
        to: { node: nid, port: { In: 'in' } },
      };
    }
  }
  return { id, name: 'Twelve', kind: 'Content', nodes, edges };
}
