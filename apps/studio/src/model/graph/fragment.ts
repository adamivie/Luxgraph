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
import { type GraphDoc } from './doc';
import { type PortType } from './types';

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
export function copyFragment(_graph: GraphDoc, _nodes: readonly EntityId[]): GraphFragment {
  throw new Error('owner: canvas agent');
}

/** Parses clipboard text into a fragment (null when it is not one). */
export function parseFragment(_text: string): GraphFragment | null {
  throw new Error('owner: canvas agent');
}

/**
 * Edits that paste `fragment` at `at` (world coordinates) with fresh ids from
 * `mint`; returns the new node ids too (they become the selection).
 */
export function pasteEdits(
  _fragment: GraphFragment,
  _at: Vec2,
  _mint: () => EntityId,
): { readonly edits: readonly LocalEdit[]; readonly nodes: readonly EntityId[] } {
  throw new Error('owner: canvas agent');
}

/**
 * Delete with reconnect (Ctrl/Cmd+Backspace): removes `nodes` and bridges each
 * removed chain from its upstream source to its downstream inputs when the
 * types still connect (`typeOf` gives resolved types; `exact`/`promote`/`auto`
 * drops only). Plain Delete passes `reconnect: false`.
 */
export function deleteEdits(
  _graph: GraphDoc,
  _nodes: readonly EntityId[],
  _opts: {
    readonly reconnect: boolean;
    readonly mint: () => EntityId;
    readonly typeOf: (node: EntityId, dir: 'in' | 'out', port: string) => PortType | null;
  },
): readonly LocalEdit[] {
  throw new Error('owner: canvas agent');
}
