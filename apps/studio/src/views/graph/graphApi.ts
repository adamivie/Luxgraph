/**
 * Shared caches of the engine's graph analysis RPCs for the node editor:
 * `graph.types` (resolved port types, R8), `graph.diagnostics` (02 §19) and
 * `graph.node_types` (the graph's user types, M1c B2 G2). One store per
 * window and query, shared by every reader (each node card reads the
 * diagnostics; one request serves them all).
 *
 * A query is fetched when its first reader subscribes, then refetched
 * (debounced 250 ms) when the graph's mirror subtree changes, on `diag`
 * (compile epochs) and on a new connection. Responses older than the latest
 * request are dropped (sequence number). The `useCatalogue` /
 * `useResolvedTypes` / `useGraphDiagnostics` hooks in `graphContext.ts` read
 * these stores.
 *
 * Owner: panels agent.
 */

import {
  builtinCatalogue,
  parseSpan,
  type EntityId,
  type GraphDiagnosticInfo,
  type GraphQuickFix,
  graphPointer,
  type GraphTarget,
  indexResolvedTypes,
  type NodeCatalogue,
  type NodeDescriptor,
  type ResolvedTypes,
  withUserTypes,
} from '@/model';
import { type ShellServices } from '@/shell';

/** One engine diagnostic (`Diagnostic`, 01 §15). */
type Diagnostic = GraphDiagnosticInfo['diagnostic'];

/** Refetch debounce after a graph patch (B2 doc §3.4). */
export const REFETCH_DEBOUNCE_MS = 250;

/** Diagnostics of a graph indexed by what they point at. */
export interface NodeDiagnostics {
  readonly byNode: ReadonlyMap<EntityId, readonly GraphDiagnosticInfo[]>;
  readonly byEdge: ReadonlyMap<EntityId, readonly GraphDiagnosticInfo[]>;
  /** Diagnostics not attached to a node or edge of this graph (gutter list). */
  readonly other: readonly GraphDiagnosticInfo[];
  /** Every diagnostic, errors first (gutter order). */
  readonly all: readonly GraphDiagnosticInfo[];
}

export const EMPTY_DIAGNOSTICS: NodeDiagnostics = { byNode: new Map(), byEdge: new Map(), other: [], all: [] };

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

const SEVERITIES: ReadonlySet<string> = new Set(['Error', 'Warning', 'Info']);

function parseDiagnostic(v: unknown): Diagnostic | null {
  const r = rec(v);
  if (r === null || typeof r['code'] !== 'string' || typeof r['message'] !== 'string') return null;
  const sev = typeof r['severity'] === 'string' && SEVERITIES.has(r['severity']) ? r['severity'] : 'Error';
  // R2 (M1c B3): shader diagnostics carry the source span ("Open shader editor at error line").
  const span = parseSpan(r['span']);
  return {
    severity: sev as Diagnostic['severity'],
    code: r['code'],
    message: r['message'],
    target: typeof r['target'] === 'string' ? r['target'] : null,
    ...(Array.isArray(r['related'])
      ? { related: (r['related'] as unknown[]).filter((x) => typeof x === 'string') }
      : {}),
    ...(typeof r['epoch'] === 'number' ? { epoch: r['epoch'] } : {}),
    ...(span === null ? {} : { span }),
  };
}

function parseFix(v: unknown): GraphQuickFix | null {
  const r = rec(v);
  if (r === null || typeof r['label'] !== 'string' || !Array.isArray(r['commands'])) return null;
  return { label: r['label'], commands: r['commands'] as unknown[] };
}

/** Narrows a `graph.diagnostics` result (untrusted JSON). */
export function parseDiagnosticsResult(res: unknown): readonly GraphDiagnosticInfo[] {
  const list = rec(res)?.['diagnostics'];
  if (!Array.isArray(list)) return [];
  const out: GraphDiagnosticInfo[] = [];
  for (const item of list as unknown[]) {
    const r = rec(item);
    const d = parseDiagnostic(r?.['diagnostic']);
    if (d === null) continue;
    const fixes = Array.isArray(r?.['fixes']) ? (r['fixes'] as unknown[]).map(parseFix).filter((f) => f !== null) : [];
    out.push({ diagnostic: d, fixes });
  }
  return out;
}

const SEVERITY_RANK: Readonly<Record<string, number>> = { Error: 0, Warning: 1, Info: 2 };

function diagKey(d: Diagnostic): string {
  return `${d.code}\u0000${d.target ?? ''}\u0000${d.message}`;
}

/** The entity a diagnostic target points at inside graph `graph` (`/graphs/g/nodes/n/…`), else null. */
export function targetOf(
  target: string | null | undefined,
  graph: EntityId,
): { readonly kind: 'node' | 'edge'; readonly id: EntityId } | null {
  if (typeof target !== 'string') return null;
  const parts = target.split('/');
  // ['', 'graphs', g, 'nodes'|'edges', id, …]
  if (parts[1] !== 'graphs' || parts[2] !== graph) return null;
  const id = parts[4];
  if (id === undefined || id === '') return null;
  if (parts[3] === 'nodes') return { kind: 'node', id };
  if (parts[3] === 'edges') return { kind: 'edge', id };
  return null;
}

/**
 * Indexes the analysis diagnostics of `graph` plus the compile diagnostics
 * (`diag` topic) that target it; duplicates (same code, target, message)
 * are listed once, keeping the one with quick-fixes.
 */
export function indexDiagnostics(
  graph: EntityId,
  analysis: readonly GraphDiagnosticInfo[],
  compile: readonly Diagnostic[],
): NodeDiagnostics {
  const seen = new Map<string, GraphDiagnosticInfo>();
  for (const info of analysis) {
    const k = diagKey(info.diagnostic);
    const prev = seen.get(k);
    if (prev === undefined || (prev.fixes.length === 0 && info.fixes.length > 0)) seen.set(k, info);
  }
  for (const d of compile) {
    if (typeof d.target !== 'string' || !d.target.startsWith(`/graphs/${graph}`)) continue;
    const k = diagKey(d);
    if (!seen.has(k)) seen.set(k, { diagnostic: d, fixes: [] });
  }
  const all = [...seen.values()].sort(
    (a, b) => (SEVERITY_RANK[a.diagnostic.severity] ?? 9) - (SEVERITY_RANK[b.diagnostic.severity] ?? 9),
  );
  const byNode = new Map<EntityId, GraphDiagnosticInfo[]>();
  const byEdge = new Map<EntityId, GraphDiagnosticInfo[]>();
  const other: GraphDiagnosticInfo[] = [];
  for (const info of all) {
    const t = targetOf(info.diagnostic.target, graph);
    if (t === null) other.push(info);
    else {
      const m = t.kind === 'node' ? byNode : byEdge;
      const list = m.get(t.id) ?? [];
      list.push(info);
      m.set(t.id, list);
    }
  }
  return { byNode, byEdge, other, all };
}

function unescapePointer(seg: string): string {
  return seg.replace(/~1/g, '/').replace(/~0/g, '~');
}

/**
 * The diagnostics of the graph `target` points at (M1c-C1 X1). At the root
 * this is `all` as indexed; inside an inline subgraph only the diagnostics
 * whose nested target (`/graphs/g/nodes/H/subgraph/Inline/nodes/n/…`) lies
 * under the subgraph's pointer, indexed by the inner node / edge they name.
 * Outside a subgraph the engine attributes them to the host node instead.
 */
export function diagnosticsAt(d: NodeDiagnostics, target: GraphTarget): NodeDiagnostics {
  if (target.chain.length === 0) return d;
  const prefix = `${graphPointer(target)}/`;
  const byNode = new Map<EntityId, GraphDiagnosticInfo[]>();
  const byEdge = new Map<EntityId, GraphDiagnosticInfo[]>();
  const all: GraphDiagnosticInfo[] = [];
  const other: GraphDiagnosticInfo[] = [];
  for (const info of d.all) {
    const t = info.diagnostic.target;
    if (typeof t !== 'string' || !t.startsWith(prefix)) continue;
    all.push(info);
    const [kind, raw] = t.slice(prefix.length).split('/');
    const id = raw === undefined || raw === '' ? null : unescapePointer(raw);
    // A target deeper in a nested subgraph names its host here (`nodes/H2/subgraph/…`).
    if (id !== null && (kind === 'nodes' || kind === 'edges')) {
      const m = kind === 'nodes' ? byNode : byEdge;
      const list = m.get(id) ?? [];
      list.push(info);
      m.set(id, list);
    } else other.push(info);
  }
  return { byNode, byEdge, other, all };
}

/** True when a graph JSON (with inline subgraphs) uses a type that is not built in (`user.…`). */
export function usesUserTypes(json: unknown, depth = 0): boolean {
  const g = rec(json);
  if (g === null || depth > 16) return false;
  const nodes = rec(g['nodes']);
  if (nodes === null) return false;
  for (const raw of Object.values(nodes)) {
    const n = rec(raw);
    if (n === null) continue;
    if (typeof n['ty'] === 'string' && n['ty'].startsWith('user.')) return true;
    const inline = rec(rec(n['subgraph'])?.['Inline']);
    if (inline !== null && usesUserTypes(inline, depth + 1)) return true;
  }
  return false;
}

interface Entry<T> {
  value: T;
  refs: number;
  seq: number;
  timer: ReturnType<typeof setTimeout> | null;
  listeners: Set<() => void>;
  stop: (() => void) | null;
}

/** What one query needs: how to fetch, how to read the result, and the empty value. */
export interface GraphQuery<T> {
  readonly empty: T;
  /** Null = nothing to fetch for this graph right now (the empty value applies). */
  readonly request: (
    graph: EntityId,
    instance: unknown,
    graphJson: unknown,
  ) => { method: string; params: unknown } | null;
  readonly parse: (graph: EntityId, result: unknown) => T;
  /** Combines the fetched value with the store's `diag` slice (diagnostics only). */
  readonly derive?: (graph: EntityId, fetched: T, compile: readonly Diagnostic[]) => T;
}

/** A per-window store of one graph query, keyed by graph and instance. */
export class GraphQueryStore<T> {
  private readonly services: ShellServices;
  private readonly query: GraphQuery<T>;
  private readonly entries = new Map<string, Entry<T>>();
  private readonly onValue: ((value: T) => void) | null;

  /** `onValue` sees every parsed answer (the node types store feeds {@link UserTypeMemory}). */
  constructor(services: ShellServices, query: GraphQuery<T>, onValue: ((value: T) => void) | null = null) {
    this.services = services;
    this.query = query;
    this.onValue = onValue;
  }

  private static key(graph: EntityId, instance: unknown): string {
    return `${graph}\u0000${JSON.stringify(instance ?? null)}`;
  }

  /** The current value (the empty value before the first answer). */
  read(graph: EntityId, instance: unknown): T {
    return this.entries.get(GraphQueryStore.key(graph, instance))?.value ?? this.query.empty;
  }

  subscribe(graph: EntityId, instance: unknown, fn: () => void): () => void {
    const key = GraphQueryStore.key(graph, instance);
    let e = this.entries.get(key);
    if (e === undefined) {
      e = { value: this.query.empty, refs: 0, seq: 0, timer: null, listeners: new Set(), stop: null };
      this.entries.set(key, e);
    }
    const entry = e;
    entry.refs++;
    entry.listeners.add(fn);
    if (entry.refs === 1) entry.stop = this.start(graph, instance, entry);
    return () => {
      entry.listeners.delete(fn);
      entry.refs--;
      if (entry.refs === 0) {
        entry.stop?.();
        entry.stop = null;
        if (entry.timer !== null) clearTimeout(entry.timer);
        entry.timer = null;
        entry.seq++;
        this.entries.delete(key);
      }
    };
  }

  private start(graph: EntityId, instance: unknown, entry: Entry<T>): () => void {
    const { store, host } = this.services;
    let fetched: T = this.query.empty;
    const publish = (): void => {
      const compile = store.getState().diag.items;
      const next = this.query.derive === undefined ? fetched : this.query.derive(graph, fetched, compile);
      if (next === entry.value) return;
      entry.value = next;
      for (const l of [...entry.listeners]) l();
    };
    const fetchNow = (): void => {
      entry.timer = null;
      const client = host.connection?.client;
      const graphJson = rec(store.getState().doc.mirror['graphs'])?.[graph];
      const req = this.query.request(graph, instance, graphJson);
      const seq = ++entry.seq;
      if (client === undefined || req === null || graphJson === undefined) {
        fetched = this.query.empty;
        publish();
        return;
      }
      client.request(req.method, req.params).then(
        (res) => {
          if (seq !== entry.seq) return;
          fetched = this.query.parse(graph, res);
          this.onValue?.(fetched);
          publish();
        },
        () => {
          // The engine could not analyse the graph (unknown graph, older engine): nothing to show;
          // the compile diagnostics of the `diag` topic still apply.
          if (seq !== entry.seq) return;
          fetched = this.query.empty;
          publish();
        },
      );
    };
    const schedule = (): void => {
      if (entry.timer !== null) clearTimeout(entry.timer);
      entry.timer = setTimeout(fetchNow, REFETCH_DEBOUNCE_MS);
    };
    fetchNow();
    const unsubStore = store.subscribe((s, prev) => {
      const g = rec(s.doc.mirror['graphs'])?.[graph];
      const pg = rec(prev.doc.mirror['graphs'])?.[graph];
      if (g !== pg) schedule();
      if (s.diag !== prev.diag) {
        publish();
        if (s.diag.epoch !== prev.diag.epoch) schedule();
      }
    });
    const unsubHost = host.subscribe(() => {
      schedule();
    });
    return () => {
      unsubStore();
      unsubHost();
    };
  }
}

const TYPES_QUERY: GraphQuery<ResolvedTypes | null> = {
  empty: null,
  request: (graph, instance) => ({
    method: 'graph.types',
    params: instance === null ? { graph } : { graph, instance },
  }),
  parse: (_graph, res) => {
    const r = rec(res);
    const epoch = r?.['epoch'];
    const ports = r?.['ports'];
    if (typeof epoch !== 'number' || !Array.isArray(ports)) return null;
    return indexResolvedTypes({ epoch, ports: ports as unknown[] });
  },
};

const DIAG_QUERY: GraphQuery<NodeDiagnostics> = {
  empty: EMPTY_DIAGNOSTICS,
  request: (graph) => ({ method: 'graph.diagnostics', params: { graph } }),
  parse: (graph, res) => indexDiagnostics(graph, parseDiagnosticsResult(res), []),
  derive: (graph, fetched, compile) => {
    const own = compile.filter((d) => typeof d.target === 'string' && d.target.startsWith(`/graphs/${graph}`));
    return own.length === 0 ? fetched : indexDiagnostics(graph, fetched.all, own);
  },
};

const NODE_TYPES_QUERY: GraphQuery<NodeCatalogue> = {
  empty: builtinCatalogue(),
  request: (graph, _instance, graphJson) =>
    usesUserTypes(graphJson) ? { method: 'graph.node_types', params: { graph } } : null,
  parse: (_graph, res) => {
    const list = rec(res)?.['types'];
    return Array.isArray(list) ? withUserTypes(builtinCatalogue(), list as unknown[]).catalogue : builtinCatalogue();
  },
};

/** User type descriptors a window remembers for catalogue lookups (LRU). */
export const REMEMBERED_USER_TYPES = 64;

/**
 * The user type descriptors (`user.*`, e.g. `user.shader:<sha256>`) this window has seen: every
 * `graph.node_types` answer, and the reflected descriptor of each shader source the editor
 * applies. A document patch that changes a node's `ty` (a shader apply, its undo or redo)
 * arrives before the debounced `graph.node_types` refetch; `useCatalogue` falls back to this
 * memory for lookups in that gap, so the node card and the inspector never flash "Unknown type".
 * Lookups only: the palette lists what the engine reports for the graph, never remembered types.
 */
export class UserTypeMemory {
  private readonly map = new Map<string, NodeDescriptor>();
  private snap: ReadonlyMap<string, NodeDescriptor> = new Map();
  private readonly listeners = new Set<() => void>();

  /** Adds (or refreshes the recency of) user descriptors; built-ins are ignored. */
  remember(descriptors: readonly NodeDescriptor[]): void {
    let changed = false;
    for (const d of descriptors) {
      if (!d.ty.startsWith('user.')) continue;
      const had = this.map.get(d.ty);
      this.map.delete(d.ty);
      this.map.set(d.ty, had ?? d);
      if (had === undefined) changed = true;
    }
    for (const oldest of this.map.keys()) {
      if (this.map.size <= REMEMBERED_USER_TYPES) break;
      this.map.delete(oldest);
    }
    if (!changed) return;
    this.snap = new Map(this.map);
    for (const l of [...this.listeners]) l();
  }

  /** The remembered descriptors by type; a new map on every addition (for `useSyncExternalStore`). */
  readonly snapshot = (): ReadonlyMap<string, NodeDescriptor> => this.snap;

  readonly subscribe = (fn: () => void): (() => void) => {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  };
}

/** `base` whose lookups fall back to `remembered` (its list and palette categories are unchanged). */
export function withRememberedTypes(
  base: NodeCatalogue,
  remembered: ReadonlyMap<string, NodeDescriptor>,
): NodeCatalogue {
  if (remembered.size === 0) return base;
  return { get: (ty) => base.get(ty) ?? remembered.get(ty), all: base.all, categories: base.categories };
}

interface Stores {
  readonly types: GraphQueryStore<ResolvedTypes | null>;
  readonly diagnostics: GraphQueryStore<NodeDiagnostics>;
  readonly nodeTypes: GraphQueryStore<NodeCatalogue>;
  readonly userTypes: UserTypeMemory;
}

const perWindow = new WeakMap<ShellServices, Stores>();

/** The window's graph query stores. */
export function graphApiFor(services: ShellServices): Stores {
  let s = perWindow.get(services);
  if (s === undefined) {
    const userTypes = new UserTypeMemory();
    s = {
      types: new GraphQueryStore(services, TYPES_QUERY),
      diagnostics: new GraphQueryStore(services, DIAG_QUERY),
      nodeTypes: new GraphQueryStore(services, NODE_TYPES_QUERY, (catalogue) => {
        userTypes.remember(catalogue.all);
      }),
      userTypes,
    };
    perWindow.set(services, s);
  }
  return s;
}
