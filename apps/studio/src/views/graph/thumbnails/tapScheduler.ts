/**
 * Thumbnail tap scheduler (07 §8.6), pure. Candidates are visible nodes with
 * a previewable output (Frame / Field / PixelSignal → image tap; Scalar /
 * Color → scalar tap; Texture outputs are not tappable). Priority:
 * `1000·selected + 500·hovered≥400ms + 300·graph output + 200·pinned
 *  + 100·on-screen area fraction + 50·recently edited (≤ 5 s)`.
 *
 * The desired set is the top {@link MAX_TAPS} taps. The engine allocates one
 * of its 8 preview slots (`NODE_SLOTS`) for every `node_tap` stream, scalar
 * previews included, so scalar taps count toward the same budget here (07
 * §8.6 exempts them only when the engine serves them from slot values, which
 * the M1 engine does not).
 *
 * The desired set is applied only when the viewport settled ≥ 500 ms and no
 * pointer gesture runs, and then only when it differs from the open set by
 * ≥ 2 nodes, the selected node is missing, or it only grows (no open tap is
 * closed) — so taps never churn while panning (07 §27.6 test 8). The slots
 * are shared by every client: a refused open marks the node "busy"; it sits
 * out {@link BUSY_RETRY_MS} and is then retried by the next decision.
 *
 * Owner: panels agent.
 */

import { type EntityId } from '@/model';

/** Concurrent tap streams per editor (07 §8.6, engine `NODE_SLOTS`). */
export const MAX_TAPS = 8;
export const SETTLE_MS = 500;
export const HOVER_MS = 400;
export const RECENT_EDIT_MS = 5000;
export const MIN_SET_CHANGE = 2;
/** A node refused for lack of engine slots is retried after this long (engine `retry_after_ms` 1000, doubled). */
export const BUSY_RETRY_MS = 2000;
/** Decision cadence of the transport (`useNodeTaps`), never per frame. */
export const DECISION_INTERVAL_MS = 250;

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
  /** Currently open taps (node ids). */
  readonly open: ReadonlySet<EntityId>;
  readonly viewportSettledAt: number;
  readonly gestureActive: boolean;
  /** Nodes whose last open was refused (all slots busy) and when. */
  readonly busy: ReadonlyMap<EntityId, number>;
  /**
   * Nodes of the graph (on screen or not). An open tap on a node outside it
   * (deleted, grouped away, undone) is closed at the next settled decision
   * even when the set changes by less than {@link MIN_SET_CHANGE}: the engine
   * would otherwise keep the slot and report the stale tap (`W01-NODE-TAP`).
   * Omitted: every open tap's node is taken to exist.
   */
  readonly exists?: ReadonlySet<EntityId>;
}

/** 07 §8.6 priority of a candidate at `now`. */
export function tapPriority(c: TapCandidate, now: number): number {
  const hovered = c.hoveredSince !== null && now - c.hoveredSince >= HOVER_MS;
  const edited = c.editedAt !== null && now - c.editedAt <= RECENT_EDIT_MS && now >= c.editedAt;
  const area = Number.isFinite(c.areaFraction) ? Math.min(1, Math.max(0, c.areaFraction)) : 0;
  return (
    (c.selected ? 1000 : 0) +
    (hovered ? 500 : 0) +
    (c.graphOutput ? 300 : 0) +
    (c.pinned ? 200 : 0) +
    100 * area +
    (edited ? 50 : 0)
  );
}

/** The top {@link MAX_TAPS} candidates by priority (ties by node id, so the order is stable). */
export function desiredTaps(input: Pick<TapDecisionInput, 'now' | 'candidates' | 'busy'>): readonly TapCandidate[] {
  const seen = new Set<EntityId>();
  const ranked: { readonly c: TapCandidate; readonly p: number }[] = [];
  for (const c of input.candidates) {
    if (seen.has(c.node)) continue;
    seen.add(c.node);
    const refusedAt = input.busy.get(c.node);
    if (refusedAt !== undefined && input.now - refusedAt < BUSY_RETRY_MS) continue;
    ranked.push({ c, p: tapPriority(c, input.now) });
  }
  ranked.sort((a, b) => b.p - a.p || (a.c.node < b.c.node ? -1 : a.c.node > b.c.node ? 1 : 0));
  return ranked.slice(0, MAX_TAPS).map((r) => r.c);
}

/** The taps to hold open (null = keep the current set). */
export function decideTaps(input: TapDecisionInput): ReadonlySet<EntityId> | null {
  if (input.gestureActive || input.now - input.viewportSettledAt < SETTLE_MS) return null;
  const exists = input.exists;
  // A tap whose node left the graph is always closed (no MIN_SET_CHANGE hysteresis).
  if (exists !== undefined && [...input.open].some((n) => !exists.has(n)))
    return new Set(desiredTaps(input).map((c) => c.node));
  const desired = new Set(desiredTaps(input).map((c) => c.node));
  let added = 0;
  let removed = 0;
  for (const n of desired) if (!input.open.has(n)) added++;
  for (const n of input.open) if (!desired.has(n)) removed++;
  if (added === 0 && removed === 0) return null;
  const selected = input.candidates.find((c) => c.selected);
  const selectedMissing = selected !== undefined && desired.has(selected.node) && !input.open.has(selected.node);
  const growsOnly = removed === 0 && input.open.size + added <= MAX_TAPS;
  if (selectedMissing || growsOnly || added + removed >= MIN_SET_CHANGE) return desired;
  return null;
}
