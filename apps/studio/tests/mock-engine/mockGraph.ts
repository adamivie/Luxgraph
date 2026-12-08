/**
 * Mock expansion of `Command::Graph` (`lux-commands::GraphCommand`, 02 §4)
 * into document sets for the node editor (docs/dev/M1c-B2-node-editor.md).
 * Each op becomes `{path, value}` writes against `/graphs/{id}/…` (value
 * `undefined` removes); the MockEngine's batch executor records the inverse
 * of every write, so undo / redo of a graph edit restores the document.
 *
 * Mirrors the engine rules the Studio relies on: at most one edge per input
 * (`connect` replaces the edge into the same input), removing a node drops
 * its incident edges, `set_param` with `null` resets to the default (removes
 * the stored value), references to missing graphs / nodes are errors.
 *
 * Owner: canvas agent.
 */

import { type Json } from '../../src/model/json';
import { materializeConverter } from './mockNodeEditor';
import { descriptorOf, reflectErrors, shaderType } from './mockShader';

type Rec = Record<string, unknown>;
interface GraphSet {
  readonly path: string;
  readonly value: Json | undefined;
}

const SUBGRAPH_NODE_TYPE = 'lux.struct.subgraph@1';

const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);
const esc = (s: string): string => s.replace(/~/g, '~0').replace(/\//g, '~1');
const json = (v: unknown): Json => v as Json;
const str = (v: unknown, what: string): string => {
  if (typeof v !== 'string' || v === '') throw new Error(`${what} must be a non-empty string`);
  return v;
};

let nextId = 1;
const freshId = (prefix: string): string => `${prefix}${String(nextId++).padStart(6, '0')}`;

function graphOf(doc: Readonly<Record<string, unknown>>, id: string): Rec {
  const graphs = doc['graphs'];
  const g = isRec(graphs) ? graphs[id] : undefined;
  if (!isRec(g)) throw new Error(`unknown graph ${id}`);
  return g;
}

const nodesOf = (g: Rec): Rec => (isRec(g['nodes']) ? g['nodes'] : {});
const edgesOf = (g: Rec): Rec => (isRec(g['edges']) ? g['edges'] : {});

function nodeOf(g: Rec, graph: string, id: string): Rec {
  const n = nodesOf(g)[id];
  if (!isRec(n)) throw new Error(`unknown node ${id} in graph ${graph}`);
  return n;
}

/** Walks `at` (host node ids) into nested inline subgraphs; graph-level ops refuse a non-empty `at`. */
function resolveAt(root: Rec, graph: string, rootBase: string, at: unknown, op: string): { g: Rec; base: string } {
  if (at === undefined || at === null) return { g: root, base: rootBase };
  if (!Array.isArray(at)) throw new Error('at must be an array of node ids');
  if (at.length > 0 && op === 'remove_graph') throw new Error(`${op} cannot target an inline subgraph (at)`);
  let g = root;
  let base = rootBase;
  for (const raw of at) {
    const host = str(raw, 'at host');
    const sub = nodeOf(g, graph, host)['subgraph'];
    const inline = isRec(sub) ? sub['Inline'] : undefined;
    if (!isRec(inline)) throw new Error(`node ${host} has no inline subgraph`);
    g = inline;
    base = `${base}/nodes/${esc(host)}/subgraph/Inline`;
  }
  return { g, base };
}

/** The single key of a `PortKey` JSON (`{"In": "x"}` → `In:x`), for "same input" comparisons. */
function portId(ref: unknown): string | null {
  if (!isRec(ref) || typeof ref['node'] !== 'string' || !isRec(ref['port'])) return null;
  const [k] = Object.keys(ref['port']);
  if (k === undefined) return null;
  const key = ref['port'][k];
  return typeof key === 'string' ? `${ref['node']}|${k}:${key}` : null;
}

function incidentEdges(g: Rec, nodes: ReadonlySet<string>): string[] {
  const out: string[] = [];
  for (const [id, e] of Object.entries(edgesOf(g))) {
    if (!isRec(e)) continue;
    const from = isRec(e['from']) ? e['from']['node'] : undefined;
    const to = isRec(e['to']) ? e['to']['node'] : undefined;
    if ((typeof from === 'string' && nodes.has(from)) || (typeof to === 'string' && nodes.has(to))) out.push(id);
  }
  return out;
}

/** Ensures `{base}/{key}` is an object (a set below a missing container would fail). */
function ensureObject(sets: GraphSet[], parent: Rec, base: string, key: string): void {
  if (!isRec(parent[key])) sets.push({ path: `${base}/${esc(key)}`, value: {} });
}

/** The sets of one graph command, or null when `args` is not a graph op. */
export function expandGraphCommand(doc: Readonly<Record<string, unknown>>, cmd: unknown): GraphSet[] | null {
  if (!isRec(cmd) || cmd['kind'] !== 'graph' || !isRec(cmd['args'])) return null;
  const a = cmd['args'];
  const op = typeof a['op'] === 'string' ? a['op'] : '';
  if (op === 'add_graph' || op === 'replace_graph') {
    const g = a['graph'];
    if (!isRec(g)) throw new Error(`${op}: graph must be an object`);
    const id = str(g['id'], 'graph id');
    const graphs = doc['graphs'];
    const exists = isRec(graphs) && isRec(graphs[id]);
    if (op === 'add_graph' && exists) throw new Error(`graph ${id} already exists`);
    if (op === 'replace_graph' && !exists) throw new Error(`unknown graph ${id}`);
    const sets: GraphSet[] = [];
    if (!isRec(graphs)) sets.push({ path: '/graphs', value: {} });
    sets.push({ path: `/graphs/${esc(id)}`, value: json(g) });
    return sets;
  }
  const graph = str(a['graph'], 'graph');
  // `GraphEdit.at` (M1c-C1 X1): the op applies inside the inline subgraph the host chain names.
  const { g, base } = resolveAt(graphOf(doc, graph), graph, `/graphs/${esc(graph)}`, a['at'], op);
  const nodePath = (id: string): string => `${base}/nodes/${esc(id)}`;
  switch (op) {
    case 'remove_graph':
      return [{ path: base, value: undefined }];
    case 'add_node': {
      const node = a['node'];
      if (!isRec(node)) throw new Error('add_node: node must be an object');
      const id = str(node['id'], 'node id');
      if (isRec(nodesOf(g)[id])) throw new Error(`node ${id} already exists`);
      str(node['ty'], 'node type');
      const sets: GraphSet[] = [];
      ensureObject(sets, g, base, 'nodes');
      sets.push({ path: nodePath(id), value: json(node) });
      return sets;
    }
    case 'remove_node':
    case 'remove_nodes': {
      const ids = op === 'remove_node' ? [str(a['node'], 'node')] : Array.isArray(a['nodes']) ? a['nodes'] : [];
      const set = new Set<string>();
      for (const id of ids) {
        const s = str(id, 'node');
        nodeOf(g, graph, s);
        set.add(s);
      }
      return [
        ...incidentEdges(g, set).map((e) => ({ path: `${base}/edges/${esc(e)}`, value: undefined })),
        ...[...set].map((id) => ({ path: nodePath(id), value: undefined })),
      ];
    }
    case 'connect': {
      const edge = a['edge'];
      if (!isRec(edge)) throw new Error('connect: edge must be an object');
      const id = str(edge['id'], 'edge id');
      const from = edge['from'];
      const to = edge['to'];
      const fromId = portId(from);
      const toId = portId(to);
      if (fromId === null || toId === null || !isRec(from) || !isRec(to)) throw new Error('connect: bad port refs');
      nodeOf(g, graph, str(from['node'], 'edge source'));
      nodeOf(g, graph, str(to['node'], 'edge target'));
      if (!isRec(from['port']) || from['port']['Out'] === undefined) throw new Error('edge source must be an output');
      if (isRec(to['port']) && to['port']['Out'] !== undefined) throw new Error('edge target must be an input');
      if (from['node'] === to['node']) throw new Error('edge would form a cycle');
      const sets: GraphSet[] = [];
      ensureObject(sets, g, base, 'edges');
      // At most one edge per input: the new edge replaces the old one.
      for (const [eid, e] of Object.entries(edgesOf(g)))
        if (eid !== id && isRec(e) && portId(e['to']) === toId)
          sets.push({ path: `${base}/edges/${esc(eid)}`, value: undefined });
      sets.push({ path: `${base}/edges/${esc(id)}`, value: json(edge) });
      return sets;
    }
    case 'disconnect': {
      const id = str(a['edge'], 'edge');
      if (!isRec(edgesOf(g)[id])) throw new Error(`unknown edge ${id}`);
      return [{ path: `${base}/edges/${esc(id)}`, value: undefined }];
    }
    case 'set_param': {
      const node = str(a['node'], 'node');
      const n = nodeOf(g, graph, node);
      const key = str(a['param'], 'param');
      const params = isRec(n['params']) ? n['params'] : null;
      const path = `${nodePath(node)}/params/${esc(key)}`;
      // The same test hook as the generic `set` path: `{__reject: true}` fails validation.
      if (isRec(a['value']) && a['value']['__reject'] === true) throw new Error('rejected by test');
      if (a['value'] === null || a['value'] === undefined)
        return params?.[key] !== undefined ? [{ path, value: undefined }] : [];
      const sets: GraphSet[] = [];
      if (params === null) sets.push({ path: `${nodePath(node)}/params`, value: {} });
      sets.push({ path, value: json(a['value']) });
      return sets;
    }
    case 'apply_node_preset': {
      const node = str(a['node'], 'node');
      const n = nodeOf(g, graph, node);
      const values = isRec(a['values']) ? a['values'] : {};
      const params = isRec(n['params']) ? n['params'] : null;
      const sets: GraphSet[] = [];
      if (params === null) sets.push({ path: `${nodePath(node)}/params`, value: {} });
      for (const [k, v] of Object.entries(values)) {
        const path = `${nodePath(node)}/params/${esc(k)}`;
        if (v === null) {
          if (params?.[k] !== undefined) sets.push({ path, value: undefined });
        } else sets.push({ path, value: json(v) });
      }
      return sets;
    }
    case 'move_nodes': {
      const moves = Array.isArray(a['moves']) ? a['moves'] : [];
      return moves.map((m) => {
        if (!isRec(m) || !Array.isArray(m['pos'])) throw new Error('move_nodes: bad move');
        const node = str(m['node'], 'node');
        nodeOf(g, graph, node);
        const [x, y] = m['pos'] as unknown[];
        if (typeof x !== 'number' || typeof y !== 'number' || !Number.isFinite(x) || !Number.isFinite(y))
          throw new Error('move_nodes: position must be finite');
        return { path: `${nodePath(node)}/pos`, value: [x, y] };
      });
    }
    case 'set_bypass': {
      const node = str(a['node'], 'node');
      nodeOf(g, graph, node);
      return [{ path: `${nodePath(node)}/bypass`, value: a['bypass'] === true }];
    }
    case 'set_label': {
      const node = str(a['node'], 'node');
      nodeOf(g, graph, node);
      return [{ path: `${nodePath(node)}/label`, value: typeof a['label'] === 'string' ? a['label'] : null }];
    }
    case 'set_subgraph': {
      const node = str(a['node'], 'node');
      nodeOf(g, graph, node);
      const sub = a['subgraph'];
      return [{ path: `${nodePath(node)}/subgraph`, value: sub === null || sub === undefined ? null : json(sub) }];
    }
    case 'set_shader_source': {
      // M1c B3 (editor): the engine prepares the source (rejects one that does not reflect), sets the
      // type to `user.shader:<sha256>` and reconciles params: same-name values kept, removed ones
      // pruned, new ones default (absent); explicit `params` are stored as given.
      const node = str(a['node'], 'node');
      const n = nodeOf(g, graph, node);
      const source = typeof a['source'] === 'string' ? a['source'] : '';
      const first = reflectErrors(source)[0];
      if (first !== undefined)
        throw new Error(
          `set_shader_source: ${first.message}${first.span === undefined ? '' : ` (line ${String(first.span.line)}, column ${String(first.span.col)})`}`,
        );
      const desc = descriptorOf(source);
      const keep = new Set(
        isRec(desc) && Array.isArray(desc['params'])
          ? (desc['params'] as unknown[]).flatMap((p) => (isRec(p) && typeof p['key'] === 'string' ? [p['key']] : []))
          : [],
      );
      const old = isRec(n['params']) ? n['params'] : {};
      const sets: GraphSet[] = [];
      if (!isRec(n['params'])) sets.push({ path: `${nodePath(node)}/params`, value: {} });
      sets.push({ path: `${nodePath(node)}/ty`, value: shaderType(source) });
      for (const k of Object.keys(old))
        if (k !== 'source' && k !== 'file' && !keep.has(k))
          sets.push({ path: `${nodePath(node)}/params/${esc(k)}`, value: undefined });
      sets.push({ path: `${nodePath(node)}/params/source`, value: source });
      if (isRec(a['params']))
        for (const [k, v] of Object.entries(a['params']))
          sets.push({ path: `${nodePath(node)}/params/${esc(k)}`, value: v === null ? undefined : json(v) });
      return sets;
    }
    case 'add_shader_node': {
      // M1c B3 (editor): a shader node from a source; the type is computed (`user.shader:<sha256>`).
      const source = typeof a['source'] === 'string' ? a['source'] : '';
      const first = reflectErrors(source)[0];
      if (first !== undefined) throw new Error(`add_shader_node: ${first.message}`);
      const id = typeof a['id'] === 'string' && a['id'] !== '' ? a['id'] : freshId('01SHADER');
      if (isRec(nodesOf(g)[id])) throw new Error(`node ${id} already exists`);
      const pos = Array.isArray(a['pos']) ? a['pos'] : [0, 0];
      const extra = isRec(a['params']) ? a['params'] : {};
      const node = {
        id,
        ty: shaderType(source),
        label: typeof a['label'] === 'string' && a['label'] !== '' ? a['label'] : null,
        params: { ...extra, source },
        bypass: false,
        on_error: null,
        pos: [Number(pos[0] ?? 0), Number(pos[1] ?? 0)],
      };
      const sets: GraphSet[] = [];
      ensureObject(sets, g, base, 'nodes');
      sets.push({ path: nodePath(id), value: json(node) });
      return sets;
    }
    case 'expose_param': {
      const p = a['param'];
      if (!isRec(p)) throw new Error('expose_param: param must be an object');
      const key = str(p['key'], 'exposed key');
      const sets: GraphSet[] = [];
      ensureObject(sets, g, base, 'exposed');
      sets.push({ path: `${base}/exposed/${esc(key)}`, value: json(p) });
      return sets;
    }
    case 'unexpose_param': {
      const key = str(a['key'], 'exposed key');
      const ex = isRec(g['exposed']) ? g['exposed'] : {};
      if (ex[key] === undefined) throw new Error(`unknown exposed param ${key}`);
      return [{ path: `${base}/exposed/${esc(key)}`, value: undefined }];
    }
    case 'save_preset': {
      const p = a['preset'];
      if (!isRec(p)) throw new Error('save_preset: preset must be an object');
      const id = str(p['id'], 'preset id');
      const sets: GraphSet[] = [];
      ensureObject(sets, g, base, 'presets');
      sets.push({ path: `${base}/presets/${esc(id)}`, value: json(p) });
      return sets;
    }
    case 'delete_preset': {
      const id = str(a['preset'], 'preset');
      const pr = isRec(g['presets']) ? g['presets'] : {};
      if (pr[id] === undefined) throw new Error(`unknown preset ${id}`);
      return [{ path: `${base}/presets/${esc(id)}`, value: undefined }];
    }
    case 'recall_preset':
      return recallPreset(g, graph, base, str(a['preset'], 'preset'));
    case 'group_into_subgraph':
      return groupIntoSubgraph(g, graph, base, a);
    case 'materialize_converter':
      return materializeConverter(g, base, str(a['edge'], 'edge'));
    case 'explode_subgraph':
      return explodeSubgraph(g, graph, base, str(a['node'], 'node'));
    default:
      throw new Error(`unsupported graph op ${JSON.stringify(op)}`);
  }
}

/** `recall_preset`: writes each stored `{addr: {node, param}, value}` of the preset. */
function recallPreset(g: Rec, graph: string, base: string, id: string): GraphSet[] {
  const pr = isRec(g['presets']) ? g['presets'][id] : undefined;
  if (!isRec(pr)) throw new Error(`unknown preset ${id}`);
  const sets: GraphSet[] = [];
  for (const v of Array.isArray(pr['values']) ? pr['values'] : []) {
    if (!isRec(v) || !isRec(v['addr'])) continue;
    const node = v['addr']['node'];
    const param = v['addr']['param'];
    if (typeof node !== 'string' || typeof param !== 'string') continue;
    const n = nodeOf(g, graph, node);
    if (!isRec(n['params'])) sets.push({ path: `${base}/nodes/${esc(node)}/params`, value: {} });
    sets.push({ path: `${base}/nodes/${esc(node)}/params/${esc(param)}`, value: json(v['value']) });
  }
  return sets;
}

/**
 * `group_into_subgraph`: moves the nodes (and the edges among them) into an
 * inline subgraph host at their centroid. Edges crossing the boundary are
 * rewired through interface ports named after the inner port.
 */
function groupIntoSubgraph(g: Rec, graph: string, base: string, a: Rec): GraphSet[] {
  const ids = (Array.isArray(a['nodes']) ? a['nodes'] : []).map((x) => str(x, 'node'));
  if (ids.length === 0) throw new Error('group_into_subgraph: no nodes');
  const set = new Set(ids);
  const host = typeof a['host'] === 'string' && a['host'] !== '' ? a['host'] : freshId('01HOST');
  if (isRec(nodesOf(g)[host])) throw new Error(`node ${host} already exists`);
  const innerNodes: Rec = {};
  let cx = 0;
  let cy = 0;
  for (const id of ids) {
    const n = nodeOf(g, graph, id);
    innerNodes[id] = n;
    const pos = Array.isArray(n['pos']) ? (n['pos'] as unknown[]) : [];
    cx += typeof pos[0] === 'number' ? pos[0] : 0;
    cy += typeof pos[1] === 'number' ? pos[1] : 0;
  }
  const innerEdges: Rec = {};
  const inputs: Json[] = [];
  const outputs: Json[] = [];
  const outer: GraphSet[] = [];
  for (const [eid, e] of Object.entries(edgesOf(g))) {
    if (!isRec(e) || !isRec(e['from']) || !isRec(e['to'])) continue;
    const fromIn = typeof e['from']['node'] === 'string' && set.has(e['from']['node']);
    const toIn = typeof e['to']['node'] === 'string' && set.has(e['to']['node']);
    if (fromIn && toIn) {
      innerEdges[eid] = e;
      outer.push({ path: `${base}/edges/${esc(eid)}`, value: undefined });
    } else if (toIn) {
      const port = isRec(e['to']['port']) ? Object.values(e['to']['port'])[0] : undefined;
      const key = `${typeof port === 'string' ? port : 'in'}_${String(inputs.length)}`;
      inputs.push({ key, node: json(e['to']['node']), port: json(e['to']['port']) });
      outer.push({
        path: `${base}/edges/${esc(eid)}`,
        value: json({ ...e, to: { node: host, port: { In: key } } }),
      });
    } else if (fromIn) {
      const port = isRec(e['from']['port']) ? Object.values(e['from']['port'])[0] : undefined;
      const key = `${typeof port === 'string' ? port : 'out'}_${String(outputs.length)}`;
      outputs.push({ key, node: json(e['from']['node']), port: json(e['from']['port']) });
      outer.push({
        path: `${base}/edges/${esc(eid)}`,
        value: json({ ...e, from: { node: host, port: { Out: key } } }),
      });
    }
  }
  const name = typeof a['name'] === 'string' ? a['name'] : 'Group';
  const hostNode: Json = {
    id: host,
    ty: SUBGRAPH_NODE_TYPE,
    label: name,
    params: {},
    bypass: false,
    on_error: null,
    pos: [cx / ids.length, cy / ids.length],
    subgraph: {
      Inline: json({
        id: `${host}_g`,
        name,
        kind: isRec(g) && typeof g['kind'] === 'string' ? g['kind'] : 'Content',
        nodes: innerNodes,
        edges: innerEdges,
        interface: { inputs, outputs },
      }),
    },
  };
  // Inner edges first (their removal), then the nodes, then the host and the rewired crossing edges.
  return [
    ...outer.filter((s) => s.value === undefined),
    ...ids.map((id) => ({ path: `${base}/nodes/${esc(id)}`, value: undefined })),
    { path: `${base}/nodes/${esc(host)}`, value: hostNode },
    ...outer.filter((s) => s.value !== undefined),
  ];
}

/** `explode_subgraph`: inlines an inline subgraph's nodes and edges back into the parent graph. */
function explodeSubgraph(g: Rec, graph: string, base: string, host: string): GraphSet[] {
  const n = nodeOf(g, graph, host);
  const sg = isRec(n['subgraph']) ? n['subgraph']['Inline'] : undefined;
  if (!isRec(sg)) throw new Error(`node ${host} is not an inline subgraph`);
  const iface = isRec(sg['interface']) ? sg['interface'] : {};
  const binding = (list: unknown, key: string): Rec | null => {
    for (const p of Array.isArray(list) ? list : []) if (isRec(p) && p['key'] === key) return p;
    return null;
  };
  const sets: GraphSet[] = [];
  for (const [id, inner] of Object.entries(nodesOf(sg)))
    sets.push({ path: `${base}/nodes/${esc(id)}`, value: json(inner) });
  for (const [id, e] of Object.entries(edgesOf(sg))) sets.push({ path: `${base}/edges/${esc(id)}`, value: json(e) });
  for (const [eid, e] of Object.entries(edgesOf(g))) {
    if (!isRec(e) || !isRec(e['from']) || !isRec(e['to'])) continue;
    if (e['to']['node'] === host && isRec(e['to']['port'])) {
      const key = Object.values(e['to']['port'])[0];
      const b = typeof key === 'string' ? binding(iface['inputs'], key) : null;
      sets.push({
        path: `${base}/edges/${esc(eid)}`,
        value: b === null ? undefined : json({ ...e, to: { node: b['node'], port: b['port'] } }),
      });
    } else if (e['from']['node'] === host && isRec(e['from']['port'])) {
      const key = Object.values(e['from']['port'])[0];
      const b = typeof key === 'string' ? binding(iface['outputs'], key) : null;
      sets.push({
        path: `${base}/edges/${esc(eid)}`,
        value: b === null ? undefined : json({ ...e, from: { node: b['node'], port: b['port'] } }),
      });
    }
  }
  sets.push({ path: `${base}/nodes/${esc(host)}`, value: undefined });
  return sets;
}

/**
 * A demo `graphs` value for e2e and goldens: `g1` "Plasma" (empty, as in the
 * demo document) and `g2` "Wired", a small chain Plasma → Hue shift →
 * Brightness with one free Solid.
 */
export function demoGraphs(): Record<string, Json> {
  const node = (id: string, ty: string, x: number, y: number, params: Record<string, Json> = {}): Json => ({
    id,
    ty,
    label: null,
    params,
    bypass: false,
    on_error: null,
    pos: [x, y],
  });
  const edge = (id: string, from: string, to: string): Json => ({
    id,
    from: { node: from, port: { Out: 'out' } },
    to: { node: to, port: { In: 'in' } },
  });
  return {
    g1: { id: 'g1', name: 'Plasma', kind: 'Content', nodes: {} },
    g2: {
      id: 'g2',
      name: 'Wired',
      kind: 'Content',
      nodes: {
        n1: node('n1', 'lux.gen.plasma@1', 0, 0),
        n2: node('n2', 'lux.fx.hue_shift@1', 320, 0),
        n3: node('n3', 'lux.fx.brightness@1', 640, 0),
        n4: node('n4', 'lux.gen.solid@1', 0, 260),
      },
      edges: { e1: edge('e1', 'n1', 'n2'), e2: edge('e2', 'n2', 'n3') },
    },
  };
}
