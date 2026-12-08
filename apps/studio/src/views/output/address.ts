/**
 * Click-to-address and find-address plumbing (09 C.4): `patch.lookup` for a
 * table pixel (prop pixel count and native column/row from the loaded
 * geometry), `patch.find` for a typed universe/channel or stream byte, and a
 * latest-wins guard so a slow answer never overwrites a newer one.
 *
 * Owner: patch agent.
 */

import {
  type PatchFindResult,
  type PatchLookupResult,
  type PixelAddrInfo,
} from '@/gen/proto';
import { addressReadout, type FindQuery, findReadout, modelNodeCount, type StageDoc } from '@/model';
import { type ShellServices } from '@/shell';

import { viewportBusFor } from '../stage/stageContext';
import { engineRequest } from './outputContext';

/** Latest-wins token per window and purpose. */
const tokens = new WeakMap<ShellServices, Map<string, number>>();

function take(services: ShellServices, key: string): () => boolean {
  let m = tokens.get(services);
  if (m === undefined) {
    m = new Map();
    tokens.set(services, m);
  }
  const t = (m.get(key) ?? 0) + 1;
  m.set(key, t);
  const map = m;
  return () => map.get(key) === t;
}

/** Native column/row of a table pixel from the loaded geometry, if it carries `native_xy`. */
export function nativeXyOf(services: ShellServices, pixel: number): readonly [number, number] | null {
  const g = viewportBusFor(services).get().geometry;
  const xy = g?.nativeXy;
  if (xy === null || xy === undefined || pixel * 2 + 1 >= xy.length) return null;
  return [xy[pixel * 2] ?? 0, xy[pixel * 2 + 1] ?? 0];
}

/** The readout sentence of a looked-up address. */
export function readoutOf(services: ShellServices, doc: StageDoc, addr: PixelAddrInfo): string {
  const prop = addr.prop === null || addr.prop === undefined ? undefined : doc.props[addr.prop];
  const propPixels = prop === undefined ? 0 : (modelNodeCount(prop.model) ?? 0);
  return addressReadout(addr, { propPixels, nativeXy: nativeXyOf(services, addr.pixel) });
}

export type LookupOutcome =
  | { readonly kind: 'addr'; readonly addr: PixelAddrInfo; readonly text: string }
  | { readonly kind: 'unpatched'; readonly text: string }
  | { readonly kind: 'stale' }
  | { readonly kind: 'failed' };

/** `patch.lookup` for a table pixel (latest wins: an older answer resolves `stale`). */
export async function lookupPixel(services: ShellServices, doc: StageDoc, pixel: number): Promise<LookupOutcome> {
  const current = take(services, 'lookup');
  const r = await engineRequest<PatchLookupResult>(services, 'patch.lookup', { pixel }, 'Look up address', {
    quiet: true,
  });
  if (!current()) return { kind: 'stale' };
  if (r === null) return { kind: 'failed' };
  if (r.addr === null || r.addr === undefined)
    return { kind: 'unpatched', text: `Pixel ${String(pixel)} is not patched to any output.` };
  return { kind: 'addr', addr: r.addr, text: readoutOf(services, doc, r.addr) };
}

export type FindOutcome =
  | { readonly kind: 'found'; readonly result: PatchFindResult; readonly text: string; readonly node: number | null }
  | { readonly kind: 'unused'; readonly text: string }
  | { readonly kind: 'stale' }
  | { readonly kind: 'failed' };

/** `patch.find` for a parsed query, then `patch.lookup` of the pixel for its node within the prop. */
export async function findAddress(services: ShellServices, doc: StageDoc, q: FindQuery): Promise<FindOutcome> {
  const current = take(services, 'find');
  const params =
    q.kind === 'universe'
      ? { universe: q.universe, channel: q.channel }
      : { controller: q.controller, byte: q.byte };
  const r = await engineRequest<PatchFindResult>(services, 'patch.find', params, 'Find address');
  if (!current()) return { kind: 'stale' };
  if (r === null) return { kind: 'failed' };
  if (r.unused || r.pixel === null || r.pixel === undefined) return { kind: 'unused', text: findReadout(r, doc) };
  const l = await engineRequest<PatchLookupResult>(services, 'patch.lookup', { pixel: r.pixel }, 'Find address', {
    quiet: true,
  });
  if (!current()) return { kind: 'stale' };
  const node = l?.addr?.prop_node ?? null;
  return { kind: 'found', result: r, text: findReadout(r, doc, node), node };
}

/** Lights one node of a prop white at full level (walk pixels / identify a found pixel, 09 C.4). */
export async function lightNode(services: ShellServices, prop: string, node: number, label: string): Promise<boolean> {
  const r = await engineRequest<unknown>(
    services,
    'output.test_pattern',
    { target: { prop }, pattern: { kind: 'single_node', k: node }, on: true, level: 1 },
    label,
  );
  return r !== null;
}
