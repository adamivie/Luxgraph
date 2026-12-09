/**
 * Why a node preview froze (01-10): the engine lists every `node_tap` stream that has sent
 * nothing for a second in `engine.status.node_tap_stalls`. A node card's thumbnail and its perf
 * pill show "preview stalled: <cause>" for this client's stream of that node, so a frozen preview
 * explains itself instead of only appearing in the engine log.
 *
 * Owner: nodeeditor.
 */

import { useStore } from 'zustand';

import { type NodeTapStall, type NodeTapStallCause } from '@/gen/proto';
import { type EntityId } from '@/model';
import { useOwnClientId, useServices } from '@/shell';

import { tapHubFor } from './useNodeTaps';

const CAUSE_TEXT: Record<NodeTapStallCause, string> = {
  generation: 'waiting for the engine to rebind the slot',
  empty: 'the engine has no value for this output',
  no_geometry: 'no stage layout for the thumbnail',
  encode: 'the value does not fit this preview',
  stale: 'the engine is not producing frames for it',
};

/** Short badge text of a stall cause. */
export function stallText(cause: NodeTapStallCause): string {
  return `preview stalled: ${cause.replace('_', ' ')}`;
}

/** Tooltip / accessible description of a stall cause. */
export function stallDetail(cause: NodeTapStallCause): string {
  return `Node preview stalled: ${CAUSE_TEXT[cause]}`;
}

/** The stall of this client's stream `streamId`, if the engine reports one. */
export function stallOf(
  stalls: readonly NodeTapStall[] | undefined,
  me: number | null,
  streamId: number | null,
): NodeTapStallCause | null {
  if (stalls === undefined || me === null || streamId === null) return null;
  return stalls.find((s) => s.client === me && s.stream_id === streamId)?.cause ?? null;
}

const NO_STALLS: readonly NodeTapStall[] = [];

/** The stall cause of `node`'s preview stream in this window, if any. */
export function useTapStall(node: EntityId): NodeTapStallCause | null {
  const services = useServices();
  const me = useOwnClientId();
  const stalls = useStore(services.store, (s) => s.status.engine?.node_tap_stalls ?? NO_STALLS);
  if (stalls.length === 0) return null;
  return stallOf(stalls, me, tapHubFor(services).streamIdOf(node));
}
