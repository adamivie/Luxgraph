/**
 * Holds the `node_tap` streams the scheduler decides (`stream.open {kind:
 * "node_tap", rate_hz: 15, params: {graph, instance?, node, port, preview:
 * {thumb: [192, 108]}}}`, one refcounted lease per tap through
 * `EngineClient.openStream`), parses frames (`parseTapImage`), blooms them and
 * feeds the `ThumbnailCache`. Decisions run on a 250 ms timer and on
 * selection/settle changes, never per frame. Exposes the open set for tests
 * (`window.__luxGraph.taps` in e2e builds) — 07 §27.6 test 8 counts streams.
 *
 * Owner: panels agent.
 */

import { type EntityId, type GraphTarget } from '@/model';

import { type ThumbnailCache } from './thumbnailCache';

export interface NodeTapsState {
  readonly open: ReadonlySet<EntityId>;
  readonly busy: ReadonlySet<EntityId>;
  readonly cache: ThumbnailCache;
}

export function useNodeTaps(_target: GraphTarget | null, _visible: readonly EntityId[]): NodeTapsState {
  throw new Error('owner: panels agent');
}
