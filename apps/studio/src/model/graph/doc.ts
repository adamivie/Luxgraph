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
  | { readonly kind: 'inline'; readonly graph: GraphDoc }
  | { readonly kind: 'linked'; readonly library: EntityId };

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

/** Reads `/graphs` of the document view into summaries. */
export function graphSummaries(_view: unknown): readonly GraphSummary[] {
  throw new Error('owner: canvas agent');
}

/** Parses one graph JSON value (a `/graphs/{id}` entry or an inline subgraph). */
export function readGraphJson(_json: unknown, _path: string): GraphRead | null {
  throw new Error('owner: canvas agent');
}

/**
 * The graph a target points at in the document view, or null when the root
 * graph or a host in the chain no longer exists (the editor then pops the
 * breadcrumb to the deepest existing level).
 */
export function readGraphAt(_view: unknown, _target: GraphTarget): GraphRead | null {
  throw new Error('owner: canvas agent');
}

/** `Graph.ui` narrowed (missing or foreign blobs read as {@link EMPTY_GRAPH_UI}). */
export function readGraphUi(_json: unknown): GraphUiDoc {
  throw new Error('owner: canvas agent');
}

/** The document pointer of a node of a target (`/graphs/g/nodes/n` or inside an inline subgraph). */
export function nodePointer(_target: GraphTarget, _node: EntityId): string {
  throw new Error('owner: canvas agent');
}

/** The `PortKey` JSON of a port key (`{"Out": key}` …). */
export function portKeyJson(_port: PortKeyDoc): Json {
  throw new Error('owner: canvas agent');
}
