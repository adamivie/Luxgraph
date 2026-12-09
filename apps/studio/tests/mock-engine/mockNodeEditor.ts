/**
 * Mock engine support for the M1c-C1 node editor items (nodeeditor agent):
 * `materialize_converter` (X2), the project node preset commands (X4) and a
 * synthetic `telemetry.layout` / `telemetry_frames` source (X5), following
 * the engine's wire shapes (docs/dev/M1c-C1.md).
 */

import { AUTO_CONVERTERS, type AutoConverterName } from '../../src/gen/compat';
import { classifyDrop, parsePortType, parsePortTypeSpec } from '../../src/model/graph/types';
import { NODE_DESCRIPTORS, type NodeDescriptor } from '../../src/gen/nodes';
import { type Json } from '../../src/model/json';
import {
  encodeTelemetryFrames,
  GpuTiming,
  type GpuTimingCode,
  type TelemetryNodeEntry,
} from '../../src/preview/telemetryFrames';
import { graphTypes } from './mockGraphApi';

type Rec = Record<string, unknown>;
interface DocSet {
  path: string;
  value: Json | undefined;
}

const DESCRIPTORS: ReadonlyMap<string, NodeDescriptor> = new Map(NODE_DESCRIPTORS.map((d) => [d.ty, d]));

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function esc(s: string): string {
  return s.replace(/~/g, '~0').replace(/\//g, '~1');
}

function json(v: unknown): Json {
  return JSON.parse(JSON.stringify(v)) as Json;
}

function portKeyOf(port: unknown, side: 'In' | 'Out'): string | null {
  return isRec(port) && typeof port[side] === 'string' ? port[side] : null;
}

// ------------------------------------------------------------------------------------- X2

/**
 * `materialize_converter {graph, edge}` on graph JSON `g` at pointer `base`:
 * the compiler's converter chain for the edge becomes nodes with the hidden
 * converters' derived ids (`{edge}.conv{i}`), wired in order; the edge goes.
 */
/**
 * The converter chain the compiler inserts as hidden nodes on edge `edgeId`
 * of graph JSON `g` (their ids: `{edge}.conv{i}`), or a reason it inserts none.
 */
function converterNodes(g: Rec, edgeId: string): { readonly chain: AutoConverterName[] } | { readonly none: string } {
  const edges = isRec(g['edges']) ? g['edges'] : {};
  const edge = edges[edgeId];
  if (!isRec(edge) || !isRec(edge['from']) || !isRec(edge['to'])) return { none: `unknown edge ${edgeId}` };
  const fromNode = String(edge['from']['node']);
  const toNode = String(edge['to']['node']);
  const fromPort = portKeyOf(edge['from']['port'], 'Out');
  const toPort = portKeyOf(edge['to']['port'], 'In');
  const nodes = isRec(g['nodes']) ? g['nodes'] : {};
  const target = nodes[toNode];
  if (fromPort === null || toPort === null || !isRec(target)) return { none: `edge ${edgeId} has bad ends` };
  const types = graphTypes({ graphs: { g } }, { graph: 'g' }, 0) as { ports: Rec[] };
  const out = types.ports.find((p) => p['node'] === fromNode && p['dir'] === 'out' && p['port'] === fromPort);
  const fromType = parsePortType(out?.['resolved']);
  const inDesc = DESCRIPTORS.get(String(target['ty']))?.inputs.find((p) => p.key === toPort);
  const toSpec = parsePortTypeSpec(inDesc?.type);
  if (fromType === null || toSpec === null) return { none: `edge ${edgeId}: unresolved port types` };
  const drop = classifyDrop(fromType, toSpec);
  if (drop.kind !== 'auto') return { none: `edge ${edgeId} has no automatic conversion to materialize` };
  // Like the engine's compiler pass (`lux_graph::autoconv::needs_node`): a frame input
  // rasterizes a colour field itself, so Rasterize gets no node.
  const chain = drop.chain.filter((c) => c !== 'Rasterize');
  if (chain.length === 0) return { none: `edge ${edgeId}: the edge needs no converter node` };
  return { chain };
}

export function materializeConverter(g: Rec, base: string, edgeId: string): DocSet[] {
  const planned = converterNodes(g, edgeId);
  if ('none' in planned) throw new Error(planned.none);
  const { chain } = planned;
  const edges = isRec(g['edges']) ? g['edges'] : {};
  const edge = edges[edgeId] as Rec & { from: Rec; to: Rec };
  const fromNode = String(edge.from['node']);
  const toNode = String(edge.to['node']);
  const fromPort = portKeyOf(edge.from['port'], 'Out') ?? '';
  const nodes = isRec(g['nodes']) ? g['nodes'] : {};
  const posOf = (id: string): [number, number] => {
    const n = nodes[id];
    const p = isRec(n) && Array.isArray(n['pos']) ? n['pos'] : [0, 0];
    return [Number(p[0] ?? 0), Number(p[1] ?? 0)];
  };
  const a = posOf(fromNode);
  const b = posOf(toNode);
  const sets: DocSet[] = [{ path: `${base}/edges/${esc(edgeId)}`, value: undefined }];
  let prev: { node: string; port: string } = { node: fromNode, port: fromPort };
  chain.forEach((name, i) => {
    const ty = AUTO_CONVERTERS[name].nodeType;
    const d = DESCRIPTORS.get(ty);
    const input = d?.inputs[0]?.key;
    const output = d?.outputs[0]?.key;
    if (input === undefined || output === undefined) throw new Error(`unknown converter type ${ty}`);
    const id = `${edgeId}.conv${String(i)}`;
    const slots = chain.length + 1;
    // The engine's layout: on the wire when there is room, else a row under it (240 / 320).
    const room = Math.abs(b[0] - a[0]) >= 240 * slots;
    const pos: [number, number] = room
      ? [a[0] + ((b[0] - a[0]) * (i + 1)) / slots, a[1] + ((b[1] - a[1]) * (i + 1)) / slots]
      : [(a[0] + b[0]) / 2 + 240 * (i + 1 - slots / 2), Math.max(a[1], b[1]) + 320];
    sets.push({
      path: `${base}/nodes/${esc(id)}`,
      value: {
        id,
        ty,
        label: null,
        params: {},
        bypass: false,
        on_error: null,
        pos,
      },
    });
    const e = `${edgeId}.e${String(i)}`;
    sets.push({
      path: `${base}/edges/${esc(e)}`,
      value: { id: e, from: { node: prev.node, port: { Out: prev.port } }, to: { node: id, port: { In: input } } },
    });
    prev = { node: id, port: output };
  });
  const last = `${edgeId}.e${String(chain.length)}`;
  sets.push({
    path: `${base}/edges/${esc(last)}`,
    value: { id: last, from: { node: prev.node, port: { Out: prev.port } }, to: json(edge.to) },
  });
  return sets;
}

/** The document pointer of a `node_tap` stream's node (`{graph, node, at?}`), null when malformed. */
export function nodeTapPath(params: unknown): string | null {
  if (!isRec(params) || typeof params['graph'] !== 'string' || typeof params['node'] !== 'string') return null;
  const at = Array.isArray(params['at']) ? params['at'].map(String) : [];
  const inner = at.map((h) => `/nodes/${esc(h)}/subgraph/Inline`).join('');
  return `/graphs/${esc(params['graph'])}${inner}/nodes/${esc(params['node'])}`;
}

// ------------------------------------------------------------------------------------- X4

const NAME_MAX_BYTES = 256;

/** `project` commands `save_node_preset {preset, index?}` / `delete_node_preset {preset}` at `/project/node_presets/{id}`. */
export function expandProjectNodePresetCommand(doc: Readonly<Rec>, cmd: unknown): DocSet[] | null {
  if (!isRec(cmd) || cmd['kind'] !== 'project' || !isRec(cmd['args'])) return null;
  const a = cmd['args'];
  const project = isRec(doc['project']) ? doc['project'] : {};
  const presets = isRec(project['node_presets']) ? project['node_presets'] : null;
  const sets: DocSet[] = [];
  switch (a['op']) {
    case 'save_node_preset': {
      const p = a['preset'];
      if (!isRec(p) || typeof p['id'] !== 'string' || typeof p['ty'] !== 'string' || typeof p['name'] !== 'string')
        throw new Error('save_node_preset: preset needs id, ty and name');
      const bytes = new TextEncoder().encode(p['name']).length;
      if (bytes < 1 || bytes > NAME_MAX_BYTES)
        throw new Error(`save_node_preset: name must be 1–${String(NAME_MAX_BYTES)} UTF-8 bytes`);
      if (!isRec(doc['project'])) sets.push({ path: '/project', value: {} });
      if (presets === null) sets.push({ path: '/project/node_presets', value: {} });
      sets.push({
        path: `/project/node_presets/${esc(p['id'])}`,
        value: {
          id: p['id'],
          ty: p['ty'],
          name: p['name'],
          tags: json(p['tags'] ?? []),
          values: json(p['values'] ?? {}),
        },
      });
      return sets;
    }
    case 'delete_node_preset': {
      const id = a['preset'];
      if (typeof id !== 'string' || presets?.[id] === undefined) throw new Error(`unknown node preset ${String(id)}`);
      return [{ path: `/project/node_presets/${esc(id)}`, value: undefined }];
    }
    default:
      throw new Error(`unsupported project op ${JSON.stringify(a['op'])}`);
  }
}

// ------------------------------------------------------------------------------------- X5

/** 60 Hz frame budget (ns). */
const BUDGET_NS = 16_666_666;

interface LayoutInstance {
  readonly idx: number;
  readonly owner: Json;
  readonly graph: string;
  readonly nodes: readonly string[];
  /** Per node: where it comes from (empty when every node is a document node, as the engine sends it). */
  readonly origins: readonly Json[];
}

/**
 * `telemetry.layout` of the document: one instance per track clip (fixed clip
 * and filled clip slots, `Clip` owner) and per insert (`Insert` owner), node
 * indices in document order. Deterministic so tests can assert on it.
 */
export function telemetryLayout(doc: Readonly<Rec>, epoch: number): { epoch: number; instances: Json[] } {
  const instances: LayoutInstance[] = [];
  const graphs = isRec(doc['graphs']) ? doc['graphs'] : {};
  // Document nodes, then the hidden converter nodes of the edges that need one (C1 §6.8),
  // with origins naming the edge they convert (the engine's `TelemetryNodeOrigin`).
  const nodeIds = (graph: string): { nodes: string[]; origins: Json[] } => {
    const g = graphs[graph];
    if (!isRec(g) || !isRec(g['nodes'])) return { nodes: [], origins: [] };
    const nodes = Object.keys(g['nodes']);
    const origins: Json[] = nodes.map((node) => ({ at: [], node, edge: null }));
    for (const edge of Object.keys(isRec(g['edges']) ? g['edges'] : {})) {
      const planned = converterNodes(g, edge);
      if ('none' in planned) continue;
      planned.chain.forEach((_, i) => {
        const node = `${edge}.conv${String(i)}`;
        nodes.push(node);
        origins.push({ at: [], node, edge });
      });
    }
    return { nodes, origins: origins.length > Object.keys(g['nodes']).length ? origins : [] };
  };
  const tracks = isRec(doc['mixer']) && isRec(doc['mixer']['tracks']) ? doc['mixer']['tracks'] : {};
  const add = (owner: Json, graph: unknown): void => {
    if (typeof graph !== 'string' || !isRec(graphs[graph])) return;
    instances.push({ idx: instances.length, owner, graph, ...nodeIds(graph) });
  };
  for (const [track, t] of Object.entries(tracks)) {
    if (!isRec(t)) continue;
    const fixed = isRec(t['fixed_clip']) ? t['fixed_clip'] : null;
    if (fixed !== null && typeof fixed['clip'] === 'string')
      add({ Clip: { track, clip: fixed['clip'], voice: 0 } }, fixed['graph']);
    for (const slot of Array.isArray(t['clip_slots']) ? t['clip_slots'] : []) {
      const clip = isRec(slot) && isRec(slot['clip']) ? slot['clip'] : null;
      if (clip !== null && typeof clip['clip'] === 'string')
        add({ Clip: { track, clip: clip['clip'], voice: 0 } }, clip['graph']);
    }
    for (const ins of Array.isArray(t['inserts']) ? t['inserts'] : [])
      if (isRec(ins) && typeof ins['id'] === 'string') add({ Insert: { insert: ins['id'] } }, ins['graph']);
  }
  return {
    epoch,
    instances: instances.map((i) => ({
      idx: i.idx,
      owner: i.owner,
      graph: i.graph,
      nodes: [...i.nodes],
      kernels: [],
      ...(i.origins.length > 0 ? { origins: [...i.origins] } : {}),
    })),
  };
}

/** Deterministic per-node cost (ns): a few nodes are cheap, some warm, one hot. */
function syntheticCost(node: string, frame: number): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < node.length; i += 1) h = Math.imul(h ^ node.charCodeAt(i), 0x01000193) >>> 0;
  const base = [40_000, 180_000, 420_000, 900_000, 2_400_000][h % 5] ?? 40_000;
  return base + ((h >>> 8) % 1000) * 10 + (frame % 4) * 100;
}

/** One synthetic `telemetry_frames` payload (kind 7) for `instances` of `layout`. */
export function telemetryFramesPayload(
  layout: { epoch: number; instances: Json[] },
  params: unknown,
  frame: number,
  gpu: GpuTimingCode = GpuTiming.unsupported,
): Uint8Array {
  const p = isRec(params) ? params : {};
  const want = Array.isArray(p['instances']) ? new Set(p['instances'].map(Number)) : null;
  const max = typeof p['max_nodes'] === 'number' ? p['max_nodes'] : 64;
  const nodes: TelemetryNodeEntry[] = [];
  for (const inst of layout.instances) {
    if (!isRec(inst)) continue;
    const idx = Number(inst['idx']);
    if (want !== null && !want.has(idx)) continue;
    const ids = Array.isArray(inst['nodes']) ? inst['nodes'].map(String) : [];
    ids.forEach((id, node) => {
      const cpu = syntheticCost(id, frame);
      nodes.push({
        instance: idx,
        node,
        cpu_ns: cpu,
        gpu_ns: gpu === GpuTiming.measured ? Math.round(cpu / 2) : 0xffff_ffff,
      });
    });
  }
  nodes.sort((x, y) => y.cpu_ns - x.cpu_ns);
  const kept = p['nodes'] === false ? [] : nodes.slice(0, max);
  const other = nodes.slice(kept.length).reduce((s, n) => s + n.cpu_ns, 0);
  return encodeTelemetryFrames({
    gpu_timing: gpu,
    gpu_lag: gpu === GpuTiming.measured ? 2 : 0,
    dropped: 0,
    frame_budget_ns: BUDGET_NS,
    records: [
      {
        frame,
        epoch: layout.epoch,
        wake_lateness_ns: 0,
        phase_ns: [0, 0, 0, 0, 0, 0, 0, 0],
        arr_ns: 0,
        cpu_render_ns: kept.reduce((s, n) => s + n.cpu_ns, 0) + other,
        gpu_frame_ns: 0xffff_ffff,
        events_drained: 0,
        events_dropped: 0,
        flags: 0,
        other_nodes_ns: other,
        nodes: kept,
      },
    ],
  });
}
