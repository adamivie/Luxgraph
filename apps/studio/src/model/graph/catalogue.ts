/**
 * The node catalogue the palette, inspector and canvas read (07 §8.2): the
 * generated built-in descriptors (`@/gen/nodes`) merged with a graph's
 * registered user types (`graph.node_types`, e.g. `user.shader:<sha256>`),
 * the palette categories, and the search ranking (text × compatibility ×
 * frecency, 07 §8.2).
 *
 * Owner: panels agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type NodeCategory, type NodeDescriptor } from '@/gen/nodes';

import { type DropClass, type PortTypeSpec } from './types';
import { type GraphKind } from './doc';

/** A descriptor lookup. Built-ins are always present; user types join per graph. */
export interface NodeCatalogue {
  readonly get: (ty: string) => NodeDescriptor | undefined;
  readonly all: readonly NodeDescriptor[];
  /** Palette categories in display order, each with its descriptors sorted by label. */
  readonly categories: readonly {
    readonly category: NodeCategory;
    readonly label: string;
    readonly nodes: readonly NodeDescriptor[];
  }[];
}

/** Palette order and labels of the 02 §5.3 categories. */
export const CATEGORY_ORDER: readonly NodeCategory[] = [
  'Generator',
  'Field',
  'Topology',
  'Filter',
  'Composite',
  'Control',
  'Selection',
  'Conversion',
  'Structure',
  'Debug',
];

/** The built-in catalogue (from `NODE_DESCRIPTORS`). */
export function builtinCatalogue(): NodeCatalogue {
  throw new Error('owner: panels agent');
}

/**
 * The catalogue plus user descriptors (`GraphNodeTypesResult.descriptors`,
 * untrusted JSON narrowed to `NodeDescriptor`; invalid entries are skipped and
 * reported).
 */
export function withUserTypes(
  _base: NodeCatalogue,
  _descriptors: readonly unknown[],
): { readonly catalogue: NodeCatalogue; readonly rejected: readonly string[] } {
  throw new Error('owner: panels agent');
}

/** Narrows one descriptor JSON value (shape of `nodes.ts` `NodeDescriptor`). */
export function parseDescriptor(_json: unknown): NodeDescriptor | null {
  throw new Error('owner: panels agent');
}

/** 07 §8.2 `NodeSearchQuery`. */
export interface NodeSearchQuery {
  readonly text: string;
  /** Wire being dragged: only nodes with a port that accepts it are ranked (by drop class). */
  readonly fromPort?: { readonly type: PortTypeSpec; readonly direction: 'out' | 'in' };
  readonly context: GraphKind;
}

/** 07 §8.2 `NodeSearchHit` (graph presets and library subgraphs are hits too). */
export interface NodeSearchHit {
  readonly hit:
    | { readonly kind: 'node'; readonly ty: string }
    | { readonly kind: 'library'; readonly graph: string; readonly name: string }
    | { readonly kind: 'node_preset'; readonly ty: string; readonly preset: string };
  readonly score: number;
  /** Compatibility with `fromPort` (absent without a wire). */
  readonly drop?: DropClass;
  /** Which port of the new node gets wired. */
  readonly portKey?: string;
  /** Matched character ranges of the label, for highlighting. */
  readonly highlights: readonly (readonly [number, number])[];
}

/** Recently / frequently created types (prefs-backed), decayed by age. */
export interface Frecency {
  readonly score: (ty: string) => number;
}

/** Ranks the catalogue for a query (07 §8.2 formula). Pure and synchronous: < 2 ms for 500 types. */
export function searchNodes(
  _catalogue: NodeCatalogue,
  _query: NodeSearchQuery,
  _extras: {
    readonly frecency: Frecency;
    readonly libraries: readonly { readonly id: string; readonly name: string }[];
  },
): readonly NodeSearchHit[] {
  throw new Error('owner: panels agent');
}

/** `Field·Color → Frame` style port signature of a descriptor (palette rows). */
export function portSignature(_d: NodeDescriptor): string {
  throw new Error('owner: panels agent');
}
