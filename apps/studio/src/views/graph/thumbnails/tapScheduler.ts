/**
 * Thumbnail tap scheduler (07 §8.6), pure. Candidates are visible nodes with
 * a previewable output (Frame / Texture-free spatial outputs → image tap;
 * Scalar / Color → scalar tap). Priority:
 * `1000·selected + 500·hovered≥400ms + 300·graph output + 200·pinned
 *  + 100·on-screen area fraction + 50·recently edited (≤ 5 s)`.
 * The desired set is the top {@link MAX_TAPS} image taps; it is applied only
 * when the viewport settled ≥ 500 ms, no pointer gesture runs, and it differs
 * from the open set by ≥ 2 nodes (or the selected node is missing) — so taps
 * never churn while panning (07 §27.6 test 8). The engine has 8 preview slots
 * in total (`NODE_SLOTS`), shared by every client: a refused open marks the
 * node "busy" and is retried on the next decision.
 *
 * Owner: panels agent.
 */

import { type EntityId } from '@/model';

/** Concurrent image tap streams per editor (07 §8.6, engine `NODE_SLOTS`). */
export const MAX_TAPS = 8;
export const SETTLE_MS = 500;
export const HOVER_MS = 400;
export const RECENT_EDIT_MS = 5000;
export const MIN_SET_CHANGE = 2;

export interface TapCandidate {
  readonly node: EntityId;
  readonly port: string;
  readonly preview: 'thumb' | 'scalar';
  readonly selected: boolean;
  readonly hoveredSince: number | null;
  readonly graphOutput: boolean;
  readonly pinned: boolean;
  /** Fraction of the viewport the node covers (0..1). */
  readonly areaFraction: number;
  readonly editedAt: number | null;
}

export interface TapDecisionInput {
  readonly now: number;
  readonly candidates: readonly TapCandidate[];
  /** Currently open image taps (node ids). */
  readonly open: ReadonlySet<EntityId>;
  readonly viewportSettledAt: number;
  readonly gestureActive: boolean;
  /** Nodes whose last open was refused (all slots busy) and when. */
  readonly busy: ReadonlyMap<EntityId, number>;
}

/** The image taps to hold open (null = keep the current set). */
export function decideTaps(_input: TapDecisionInput): ReadonlySet<EntityId> | null {
  throw new Error('owner: panels agent');
}

export function tapPriority(_c: TapCandidate, _now: number): number {
  throw new Error('owner: panels agent');
}
