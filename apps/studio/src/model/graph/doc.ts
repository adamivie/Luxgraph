/**
 * Typed read model of a 02 graph document (`/graphs/{id}` in the mirror,
 * `lux_model::doc::graph::Graph`) and of the editor's own `Graph.ui` blob
 * (07 §8.10). Readers narrow the untrusted mirror JSON; they never cast, and
 * an entity that does not parse is reported as a `GraphReadIssue` instead of
 * being dropped silently.
 *
 * A graph is addressed by a {@link GraphTarget}: a document graph plus the
 * chain of inline subgraph host nodes the editor navigated into (07 §8.5).
 *
 * Owner: canvas agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type EntityId, type Json, type Vec2 } from '../json';

/** `GraphKind` (02 §4.1). */
export type GraphKind = 'Content' | 'Effect' | 'Library' | 'Control';
export const GRAPH_KINDS: readonly GraphKind[] = ['Content', 'Effect', 'Library', 'Control'];

/** `ErrorPolicy`. */
export type ErrorPolicy = 'Black' | 'Bypass' | 'Hold';

/** `PortKey` JSON: `{"Out": key}` / `{"In": key}` / `{"Param": key}`. */
export type PortKeyDoc =
  | { readonly dir: 'out'; readonly key: string }
  | { readonly dir: 'in'; readonly key: string }
  | { readonly dir: 'param'; readonly key: string };

/** `PortRef`: `(node, port)` endpoint of an edge. */
export interface PortRefDoc {
  readonly node: EntityId;
  readonly port: PortKeyDoc;
}

/** `SubgraphRef` (02 §4.3). */
export type SubgraphRefDoc =
  { readonly kind: 'inline'; readonly graph: GraphDoc } | { readonly kind: 'linked'; readonly library: EntityId };

/** `NodeInstance`. `params` keeps the stored (non-default) values only. */
export interface NodeDoc {
  readonly id: EntityId;
  readonly ty: string;
  readonly label: string | null;
  readonly params: Readonly<Record<string, Json>>;
  readonly bypass: boolean;
  readonly onError: ErrorPolicy | null;
  readonly pos: Vec2;
  readonly subgraph: SubgraphRefDoc | null;
}

/** `Edge` (at most one per input). */
export interface EdgeDoc {
  readonly id: EntityId;
  readonly from: PortRefDoc;
  readonly to: PortRefDoc;
}

/** `MapCurve` (02 §4.3) as stored; the inspector edits it as JSON-shaped data. */
export type MapCurveDoc =
  | { readonly kind: 'identity' }
  | { readonly kind: 'linear'; readonly lo: number; readonly hi: number }
  | { readonly kind: 'other'; readonly json: Json };

export interface ExposedTargetDoc {
  readonly node: EntityId;
  readonly param: string;
  readonly map: MapCurveDoc;
}

/** `ExposedParam` of a graph (02 §4.3), in UI order. */
export interface ExposedParamDoc {
  readonly key: string;
  readonly label: string;
  readonly targets: readonly ExposedTargetDoc[];
  readonly default: Json | null;
  readonly group: string | null;
}

/** `PresetScope`. */
export type PresetScopeDoc =
  | { readonly kind: 'exposed' }
  | { readonly kind: 'all_params' }
  | { readonly kind: 'nodes'; readonly nodes: readonly EntityId[] };

/** `ParamAddr`. */
export type ParamAddrDoc =
  | { readonly kind: 'exposed'; readonly key: string }
  | { readonly kind: 'node'; readonly node: EntityId; readonly param: string };

/** `GraphPreset` (02 §16). */
export interface GraphPresetDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly scope: PresetScopeDoc;
  readonly values: readonly { readonly addr: ParamAddrDoc; readonly value: Json | null }[];
  /** sRGB8 pad colour. */
  readonly color: readonly [number, number, number] | null;
}

/** `InterfacePort` (`ty` stays the raw `PortTypeSpec` JSON; see `./types`). */
export interface InterfacePortDoc {
  readonly key: string;
  readonly ty: Json;
  readonly label: string;
  readonly required: boolean;
}

/** `Graph.ui` (07 §8.10, schema `luxgraph/ui-graph@1`): opaque to the engine, owned by the editor. */
export interface GraphUiDoc {
  readonly schema: 'luxgraph/ui-graph@1';
  readonly comments: readonly {
    readonly id: string;
    readonly pos: Vec2;
    readonly size: Vec2;
    readonly text: string;
    readonly color: string | null;
  }[];
  readonly frames: readonly {
    readonly id: string;
    readonly title: string;
    readonly color: string | null;
    readonly nodes: readonly EntityId[];
  }[];
  /** Nodes drawn collapsed (header only). */
  readonly collapsed: readonly EntityId[];
  /** Last viewport per graph target key, restored on open. */
  readonly viewport: { readonly x: number; readonly y: number; readonly zoom: number } | null;
}

/** An empty, valid `Graph.ui`. */
export const EMPTY_GRAPH_UI: GraphUiDoc = {
  schema: 'luxgraph/ui-graph@1',
  comments: [],
  frames: [],
  collapsed: [],
  viewport: null,
};

/** A typed graph (nodes and edges in document order). */
export interface GraphDoc {
  readonly id: EntityId;
  readonly kind: GraphKind;
  readonly name: string;
  readonly nodes: ReadonlyMap<EntityId, NodeDoc>;
  readonly edges: ReadonlyMap<EntityId, EdgeDoc>;
  readonly interface: { readonly inputs: readonly InterfacePortDoc[]; readonly outputs: readonly InterfacePortDoc[] };
  readonly exposed: readonly ExposedParamDoc[];
  readonly presets: readonly GraphPresetDoc[];
  readonly ui: GraphUiDoc;
  /** The raw JSON this was read from (inline-subgraph rewrites start from it). */
  readonly raw: Readonly<Record<string, Json>>;
}

/** Something in the mirror that did not parse (shown in the diagnostics gutter, never dropped silently). */
export interface GraphReadIssue {
  readonly path: string;
  readonly message: string;
}

/**
 * Which graph the editor shows: a document graph and the inline subgraph
 * hosts entered from it (outermost first). A linked subgraph is never part of
 * a chain: entering one opens its library graph (`root` = library id, read-only
 * until "Edit library…", 07 §8.5).
 */
export interface GraphTarget {
  readonly root: EntityId;
  readonly chain: readonly EntityId[];
}

/** Stable key of a target (`root/host/host`), for maps and prefs. */
export function targetKey(t: GraphTarget): string {
  return [t.root, ...t.chain].join('/');
}

export interface GraphRead {
  readonly graph: GraphDoc;
  readonly issues: readonly GraphReadIssue[];
}

/** Every document graph's id, name and kind, sorted by name (graph picker, breadcrumb). */
export interface GraphSummary {
  readonly id: EntityId;
  readonly name: string;
  readonly kind: GraphKind;
  readonly nodeCount: number;
}

// ---------------------------------------------------------------------------
// Readers
// ---------------------------------------------------------------------------

type Rec = Readonly<Record<string, unknown>>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function isFiniteNumber(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

/** True for JSON values (finite numbers, no `undefined`, no functions). */
function isJson(v: unknown): v is Json {
  if (v === null || typeof v === 'boolean' || typeof v === 'string') return true;
  if (typeof v === 'number') return Number.isFinite(v);
  if (Array.isArray(v)) return v.every(isJson);
  if (isRec(v)) return Object.values(v).every(isJson);
  return false;
}

/** JSON Pointer segment escaping (RFC 6901). */
export function escapePointer(seg: string): string {
  return seg.replace(/~/g, '~0').replace(/\//g, '~1');
}

function isGraphKind(v: unknown): v is GraphKind {
  return typeof v === 'string' && (GRAPH_KINDS as readonly string[]).includes(v);
}

function isErrorPolicy(v: unknown): v is ErrorPolicy {
  return v === 'Black' || v === 'Bypass' || v === 'Hold';
}

/** Parses `PortKey` JSON (`{"Out": k}` / `{"In": k}` / `{"Param": k}`). */
export function parsePortKey(v: unknown): PortKeyDoc | null {
  if (!isRec(v)) return null;
  const keys = Object.keys(v);
  if (keys.length !== 1) return null;
  const tag = keys[0];
  const key = v[tag ?? ''];
  if (typeof key !== 'string' || key === '') return null;
  if (tag === 'Out') return { dir: 'out', key };
  if (tag === 'In') return { dir: 'in', key };
  if (tag === 'Param') return { dir: 'param', key };
  return null;
}

/** True when two port keys address the same port. */
export function samePort(a: PortKeyDoc, b: PortKeyDoc): boolean {
  return a.dir === b.dir && a.key === b.key;
}

function parsePortRef(v: unknown): PortRefDoc | null {
  if (!isRec(v) || typeof v['node'] !== 'string') return null;
  const port = parsePortKey(v['port']);
  return port === null ? null : { node: v['node'], port };
}

function readVec2(v: unknown): Vec2 | null {
  return Array.isArray(v) && v.length === 2 && isFiniteNumber(v[0]) && isFiniteNumber(v[1]) ? [v[0], v[1]] : null;
}

interface Issues {
  readonly push: (path: string, message: string) => void;
}

function readMapCurve(v: unknown): MapCurveDoc {
  if (v === undefined || v === null || v === 'Identity') return { kind: 'identity' };
  if (isRec(v) && isRec(v['Linear'])) {
    const l = v['Linear'];
    if (isFiniteNumber(l['lo']) && isFiniteNumber(l['hi'])) return { kind: 'linear', lo: l['lo'], hi: l['hi'] };
  }
  return { kind: 'other', json: isJson(v) ? v : null };
}

function readExposed(v: unknown, path: string, issues: Issues): readonly ExposedParamDoc[] {
  if (v === undefined || v === null) return [];
  if (!isRec(v)) {
    issues.push(path, 'exposed params must be an object');
    return [];
  }
  const out: ExposedParamDoc[] = [];
  for (const [key, raw] of Object.entries(v)) {
    const p = `${path}/${escapePointer(key)}`;
    if (!isRec(raw) || !Array.isArray(raw['targets'])) {
      issues.push(p, 'exposed param needs a targets list');
      continue;
    }
    const targets: ExposedTargetDoc[] = [];
    raw['targets'].forEach((t: unknown, i) => {
      if (isRec(t) && typeof t['node'] === 'string' && typeof t['param'] === 'string')
        targets.push({ node: t['node'], param: t['param'], map: readMapCurve(t['map']) });
      else issues.push(`${p}/targets/${String(i)}`, 'exposed target needs node and param');
    });
    const def = raw['default'];
    out.push({
      key,
      label: typeof raw['label'] === 'string' ? raw['label'] : '',
      targets,
      default: def === undefined || !isJson(def) ? null : def,
      group: typeof raw['group'] === 'string' ? raw['group'] : null,
    });
  }
  return out;
}

function readScope(v: unknown): PresetScopeDoc | null {
  if (v === undefined || v === null || v === 'Exposed') return { kind: 'exposed' };
  if (v === 'AllParams') return { kind: 'all_params' };
  if (isRec(v) && Array.isArray(v['Nodes']) && v['Nodes'].every((n): n is string => typeof n === 'string'))
    return { kind: 'nodes', nodes: v['Nodes'] };
  return null;
}

function readAddr(v: unknown): ParamAddrDoc | null {
  if (!isRec(v)) return null;
  if (typeof v['Exposed'] === 'string') return { kind: 'exposed', key: v['Exposed'] };
  const n = v['Node'];
  if (isRec(n) && typeof n['node'] === 'string' && typeof n['param'] === 'string')
    return { kind: 'node', node: n['node'], param: n['param'] };
  return null;
}

function readPresets(v: unknown, path: string, issues: Issues): readonly GraphPresetDoc[] {
  if (v === undefined || v === null) return [];
  if (!isRec(v)) {
    issues.push(path, 'presets must be an object');
    return [];
  }
  const out: GraphPresetDoc[] = [];
  for (const [id, raw] of Object.entries(v)) {
    const p = `${path}/${escapePointer(id)}`;
    const scope = isRec(raw) ? readScope(raw['scope']) : null;
    if (!isRec(raw) || scope === null) {
      issues.push(p, 'preset is malformed');
      continue;
    }
    const values: { addr: ParamAddrDoc; value: Json | null }[] = [];
    if (Array.isArray(raw['values'])) {
      raw['values'].forEach((x: unknown, i) => {
        const addr = isRec(x) ? readAddr(x['addr']) : null;
        if (addr === null || !isRec(x)) {
          issues.push(`${p}/values/${String(i)}`, 'preset value needs an address');
          return;
        }
        const value = x['value'];
        values.push({ addr, value: value === undefined || !isJson(value) ? null : value });
      });
    }
    const c = raw['color'];
    const color =
      Array.isArray(c) && c.length === 3 && c.every((x) => isFiniteNumber(x) && x >= 0 && x <= 255)
        ? ([c[0], c[1], c[2]] as const)
        : null;
    out.push({ id, name: typeof raw['name'] === 'string' ? raw['name'] : '', scope, values, color });
  }
  return out;
}

function readInterfacePorts(v: unknown, path: string, issues: Issues): readonly InterfacePortDoc[] {
  if (v === undefined || v === null) return [];
  if (!Array.isArray(v)) {
    issues.push(path, 'interface ports must be a list');
    return [];
  }
  const out: InterfacePortDoc[] = [];
  v.forEach((raw: unknown, i) => {
    if (!isRec(raw) || typeof raw['key'] !== 'string' || !isJson(raw['ty'])) {
      issues.push(`${path}/${String(i)}`, 'interface port needs a key and a type');
      return;
    }
    out.push({
      key: raw['key'],
      ty: raw['ty'],
      label: typeof raw['label'] === 'string' ? raw['label'] : raw['key'],
      required: raw['required'] === true,
    });
  });
  return out;
}

/** `Graph.ui` narrowed (missing or foreign blobs read as {@link EMPTY_GRAPH_UI}). */
export function readGraphUi(json: unknown): GraphUiDoc {
  if (!isRec(json) || json['schema'] !== EMPTY_GRAPH_UI.schema) return EMPTY_GRAPH_UI;
  const comments: GraphUiDoc['comments'][number][] = [];
  if (Array.isArray(json['comments'])) {
    for (const c of json['comments'] as readonly unknown[]) {
      if (!isRec(c) || typeof c['id'] !== 'string') continue;
      const pos = readVec2(c['pos']);
      const size = readVec2(c['size']);
      if (pos === null || size === null) continue;
      comments.push({
        id: c['id'],
        pos,
        size,
        text: typeof c['text'] === 'string' ? c['text'] : '',
        color: typeof c['color'] === 'string' ? c['color'] : null,
      });
    }
  }
  const frames: GraphUiDoc['frames'][number][] = [];
  if (Array.isArray(json['frames'])) {
    for (const f of json['frames'] as readonly unknown[]) {
      if (!isRec(f) || typeof f['id'] !== 'string' || !Array.isArray(f['nodes'])) continue;
      frames.push({
        id: f['id'],
        title: typeof f['title'] === 'string' ? f['title'] : '',
        color: typeof f['color'] === 'string' ? f['color'] : null,
        nodes: (f['nodes'] as readonly unknown[]).filter((n): n is string => typeof n === 'string'),
      });
    }
  }
  const collapsed = Array.isArray(json['collapsed'])
    ? (json['collapsed'] as readonly unknown[]).filter((n): n is string => typeof n === 'string')
    : [];
  const vp = json['viewport'];
  const viewport =
    isRec(vp) && isFiniteNumber(vp['x']) && isFiniteNumber(vp['y']) && isFiniteNumber(vp['zoom']) && vp['zoom'] > 0
      ? { x: vp['x'], y: vp['y'], zoom: vp['zoom'] }
      : null;
  return { schema: EMPTY_GRAPH_UI.schema, comments, frames, collapsed, viewport };
}

interface NodeParse {
  readonly node: NodeDoc | null;
  readonly issues: readonly GraphReadIssue[];
}

/** Node parses per node JSON identity (immer keeps untouched nodes identical, so cards keep their props). */
const nodeCache = new WeakMap<object, NodeParse>();
/** Graph reads per graph JSON identity. */
const graphCache = new WeakMap<object, { readonly path: string; readonly read: GraphRead }>();

function readNode(key: string, raw: unknown, path: string): NodeParse {
  if (isRec(raw)) {
    const hit = nodeCache.get(raw);
    if (hit !== undefined) return hit;
  }
  const issues: GraphReadIssue[] = [];
  const push = (p: string, message: string): void => {
    issues.push({ path: p, message });
  };
  let result: NodeParse;
  if (!isRec(raw) || typeof raw['ty'] !== 'string' || raw['ty'] === '') {
    push(path, 'node needs a type (`ty`)');
    result = { node: null, issues };
  } else {
    if (typeof raw['id'] === 'string' && raw['id'] !== key) push(`${path}/id`, `node id ${raw['id']} ≠ its key`);
    const params: Record<string, Json> = {};
    const rp = raw['params'];
    if (isRec(rp)) {
      for (const [k, v] of Object.entries(rp)) {
        if (isJson(v)) params[k] = v;
        else push(`${path}/params/${escapePointer(k)}`, 'param value is not JSON');
      }
    } else if (rp !== undefined && rp !== null) push(`${path}/params`, 'params must be an object');
    const pos = readVec2(raw['pos']);
    if (raw['pos'] !== undefined && pos === null) push(`${path}/pos`, 'position must be [x, y]');
    let subgraph: SubgraphRefDoc | null = null;
    const sg = raw['subgraph'];
    if (isRec(sg)) {
      if (sg['Inline'] !== undefined) {
        const inner = readGraphJson(sg['Inline'], `${path}/subgraph/Inline`);
        if (inner === null) push(`${path}/subgraph/Inline`, 'inline subgraph does not parse');
        else {
          subgraph = { kind: 'inline', graph: inner.graph };
          issues.push(...inner.issues);
        }
      } else if (isRec(sg['Linked']) && typeof sg['Linked']['library'] === 'string') {
        subgraph = { kind: 'linked', library: sg['Linked']['library'] };
      } else push(`${path}/subgraph`, 'subgraph must be Inline or Linked');
    } else if (sg !== undefined && sg !== null) push(`${path}/subgraph`, 'subgraph must be an object');
    const onError = raw['on_error'];
    result = {
      node: {
        id: key,
        ty: raw['ty'],
        label: typeof raw['label'] === 'string' ? raw['label'] : null,
        params,
        bypass: raw['bypass'] === true,
        onError: isErrorPolicy(onError) ? onError : null,
        pos: pos ?? [0, 0],
        subgraph,
      },
      issues,
    };
  }
  if (isRec(raw)) nodeCache.set(raw, result);
  return result;
}

/** Parses one graph JSON value (a `/graphs/{id}` entry or an inline subgraph). */
export function readGraphJson(json: unknown, path: string): GraphRead | null {
  if (!isRec(json)) return null;
  const hit = graphCache.get(json);
  if (hit?.path === path) return hit.read;
  const issues: GraphReadIssue[] = [];
  const sink: Issues = {
    push: (p, message) => {
      issues.push({ path: p, message });
    },
  };
  const tail = path.split('/').pop() ?? '';
  const id =
    typeof json['id'] === 'string' && json['id'] !== '' ? json['id'] : tail.replace(/~1/g, '/').replace(/~0/g, '~');
  const kind = json['kind'];
  if (kind !== undefined && !isGraphKind(kind)) sink.push(`${path}/kind`, `unknown graph kind ${JSON.stringify(kind)}`);
  const nodes = new Map<EntityId, NodeDoc>();
  const rn = json['nodes'];
  if (isRec(rn)) {
    for (const [key, raw] of Object.entries(rn)) {
      const r = readNode(key, raw, `${path}/nodes/${escapePointer(key)}`);
      issues.push(...r.issues);
      if (r.node !== null) nodes.set(key, r.node);
    }
  } else if (rn !== undefined && rn !== null) sink.push(`${path}/nodes`, 'nodes must be an object');
  const edges = new Map<EntityId, EdgeDoc>();
  const re = json['edges'];
  if (isRec(re)) {
    for (const [key, raw] of Object.entries(re)) {
      const p = `${path}/edges/${escapePointer(key)}`;
      const from = isRec(raw) ? parsePortRef(raw['from']) : null;
      const to = isRec(raw) ? parsePortRef(raw['to']) : null;
      if (from === null || to === null) {
        sink.push(p, 'edge needs from and to port references');
        continue;
      }
      if (from.port.dir !== 'out') sink.push(p, 'edge source must be an output port');
      if (to.port.dir === 'out') sink.push(p, 'edge destination must be an input or param port');
      if (!nodes.has(from.node) || !nodes.has(to.node)) sink.push(p, 'edge references a missing node');
      edges.set(key, { id: key, from, to });
    }
  } else if (re !== undefined && re !== null) sink.push(`${path}/edges`, 'edges must be an object');
  const iface = json['interface'];
  const graph: GraphDoc = {
    id,
    kind: isGraphKind(kind) ? kind : 'Content',
    name: typeof json['name'] === 'string' ? json['name'] : '',
    nodes,
    edges,
    interface: {
      inputs: readInterfacePorts(isRec(iface) ? iface['inputs'] : undefined, `${path}/interface/inputs`, sink),
      outputs: readInterfacePorts(isRec(iface) ? iface['outputs'] : undefined, `${path}/interface/outputs`, sink),
    },
    exposed: readExposed(json['exposed'], `${path}/exposed`, sink),
    presets: readPresets(json['presets'], `${path}/presets`, sink),
    ui: readGraphUi(json['ui']),
    raw: json as Readonly<Record<string, Json>>,
  };
  const read: GraphRead = { graph, issues };
  graphCache.set(json, { path, read });
  return read;
}

function graphsOfView(view: unknown): Rec | null {
  if (!isRec(view)) return null;
  const g = view['graphs'];
  return isRec(g) ? g : null;
}

/** Reads one node JSON keyed by its own `id` (ghost previews of pending `add_node`s); null when it does not parse. */
export function readNodeJson(raw: unknown): NodeDoc | null {
  if (!isRec(raw) || typeof raw['id'] !== 'string') return null;
  return readNode(raw['id'], raw, `/nodes/${escapePointer(raw['id'])}`).node;
}

/** Reads `/graphs` of the document view into summaries. */
export function graphSummaries(view: unknown): readonly GraphSummary[] {
  const graphs = graphsOfView(view);
  if (graphs === null) return [];
  const out: GraphSummary[] = [];
  for (const [id, raw] of Object.entries(graphs)) {
    if (!isRec(raw)) continue;
    const kind = raw['kind'];
    out.push({
      id,
      name: typeof raw['name'] === 'string' && raw['name'] !== '' ? raw['name'] : id,
      kind: isGraphKind(kind) ? kind : 'Content',
      nodeCount: isRec(raw['nodes']) ? Object.keys(raw['nodes']).length : 0,
    });
  }
  return out.sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
}

/**
 * The graph a target points at in the document view, or null when the root
 * graph or a host in the chain no longer exists (the editor then pops the
 * breadcrumb to the deepest existing level).
 */
export function readGraphAt(view: unknown, target: GraphTarget): GraphRead | null {
  const graphs = graphsOfView(view);
  if (graphs === null) return null;
  let path = `/graphs/${escapePointer(target.root)}`;
  let read = readGraphJson(graphs[target.root], path);
  for (const host of target.chain) {
    if (read === null) return null;
    const node = read.graph.nodes.get(host);
    if (node?.subgraph?.kind !== 'inline') return null;
    const rawNodes = read.graph.raw['nodes'];
    const rawHost = isRec(rawNodes) ? rawNodes[host] : undefined;
    const rawSub = isRec(rawHost) ? rawHost['subgraph'] : undefined;
    path = `${path}/nodes/${escapePointer(host)}/subgraph/Inline`;
    read = readGraphJson(isRec(rawSub) ? rawSub['Inline'] : undefined, path);
  }
  return read;
}

/** The deepest prefix of `target` that still exists in the view (null when the root is gone). */
export function existingTarget(view: unknown, target: GraphTarget): GraphTarget | null {
  for (let depth = target.chain.length; depth >= 0; depth -= 1) {
    const t: GraphTarget = { root: target.root, chain: target.chain.slice(0, depth) };
    if (readGraphAt(view, t) !== null) return depth === target.chain.length ? target : t;
  }
  return null;
}

/** The document pointer of the graph a target points at. */
export function graphPointer(target: GraphTarget): string {
  let p = `/graphs/${escapePointer(target.root)}`;
  for (const host of target.chain) p += `/nodes/${escapePointer(host)}/subgraph/Inline`;
  return p;
}

/** The document pointer of a node of a target (`/graphs/g/nodes/n` or inside an inline subgraph). */
export function nodePointer(target: GraphTarget, node: EntityId): string {
  return `${graphPointer(target)}/nodes/${escapePointer(node)}`;
}

/** The document pointer of an edge of a target. */
export function edgePointer(target: GraphTarget, edge: EntityId): string {
  return `${graphPointer(target)}/edges/${escapePointer(edge)}`;
}

/** The `PortKey` JSON of a port key (`{"Out": key}` …). */
export function portKeyJson(port: PortKeyDoc): Json {
  switch (port.dir) {
    case 'out':
      return { Out: port.key };
    case 'in':
      return { In: port.key };
    case 'param':
      return { Param: port.key };
  }
}

/** Display name of a node: its label, else the descriptor label, else the type ref. */
export function nodeDisplayName(node: NodeDoc, descriptorLabel: string | undefined): string {
  if (node.label !== null && node.label !== '') return node.label;
  return descriptorLabel ?? node.ty;
}

/** The type ref of reroute nodes (drawn as dots, B2 doc §3.5). */
export const REROUTE_NODE_TYPE = 'lux.struct.reroute@1';
/** Graph output nodes (tap priority "graph output", 07 §8.6). */
export const GRAPH_OUTPUT_NODE_TYPE = 'lux.struct.graph_output@1';
export const GRAPH_INPUT_NODE_TYPE = 'lux.struct.graph_input@1';
