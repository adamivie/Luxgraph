/**
 * Track taps of the mock engine (`pixels` streams with `tap: 'track'`, 07 §12.3
 * clip thumbnails): a deterministic frame of the track's output over the whole
 * pixel table, in the stage geometry's pixel order (`stageGeometry`).
 *
 * The track lights the pixels its scope selects (05 §6.1; the mock understands
 * `All`, `None`, `NameGlob` and `Emitter: { Prop }`, and lights everything for
 * other selections) in the track's colour; the rest stays black. That is what a
 * real engine sends for a scoped track, so the Studio's thumbnail framing (fit
 * to the lit pixels) is exercised end to end.
 *
 * Owner: polish agent (C1).
 */

import { readStage } from '../../src/model/stage/read';
import { FORMAT, PixelStreamEncoder } from './lxb1Encoder';
import { modelPoints } from './mockStage';

type Rec = Record<string, unknown>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** Pixel ranges per enabled prop, in `stageGeometry`'s emitter order. */
function propRanges(
  doc: unknown,
): { readonly id: string; readonly name: string; readonly first: number; readonly len: number }[] {
  const raw = isRec(doc) && isRec(doc['stage']) ? doc['stage'] : {};
  const { doc: stage } = readStage(raw);
  const ids = (
    stage.emitter_order.length > 0 ? stage.emitter_order : Object.keys(stage.props).map((id) => ({ Prop: id }))
  )
    .flatMap((e) => ('Prop' in e ? [e.Prop] : []))
    .filter((id) => stage.props[id]?.enabled === true);
  const out: { id: string; name: string; first: number; len: number }[] = [];
  let first = 0;
  for (const id of ids) {
    const p = stage.props[id];
    if (p === undefined) continue;
    const len = modelPoints(p.model).length;
    out.push({ id, name: p.name, first, len });
    first += len;
  }
  return out;
}

function globMatch(glob: string, name: string): boolean {
  const re = new RegExp(
    `^${glob
      .split('*')
      .map((s) => s.replace(/[.+?^${}()|[\]\\]/g, '\\$&'))
      .join('.*')}$`,
    'i',
  );
  return re.test(name);
}

/** Whether a scope selection (`SelectionExpr` JSON) selects the prop. */
function selects(sel: unknown, prop: { readonly id: string; readonly name: string }): boolean {
  if (sel === 'All') return true;
  if (sel === 'None') return false;
  if (!isRec(sel)) return true;
  const glob = sel['NameGlob'];
  if (typeof glob === 'string') return globMatch(glob, prop.name);
  const emitter = sel['Emitter'];
  if (isRec(emitter) && typeof emitter['Prop'] === 'string') return emitter['Prop'] === prop.id;
  return true;
}

function trackOf(doc: unknown, track: string): Rec | null {
  const mixer = isRec(doc) ? doc['mixer'] : undefined;
  const tracks = isRec(mixer) ? mixer['tracks'] : undefined;
  const t = isRec(tracks) ? tracks[track] : undefined;
  return isRec(t) ? t : null;
}

/** rgb565 of an sRGB byte triple. */
function rgb565(r: number, g: number, b: number): number {
  return ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
}

/**
 * One frame of the track tap `params` (`{ tap: 'track', track_id, decimate, format }`): the
 * encoded LXB1 message(s), or null when the params do not name a track of the document.
 * `dark`: the frame is all black (the off phase of a strobing track).
 */
export function trackTapMessages(
  doc: unknown,
  params: unknown,
  streamId: number,
  seq: number,
  epochLo: number,
  dark = false,
): Uint8Array[] | null {
  if (!isRec(params) || params['tap'] !== 'track' || typeof params['track_id'] !== 'string') return null;
  const track = trackOf(doc, params['track_id']);
  if (track === null) return null;
  const color = Array.isArray(track['color'])
    ? track['color'].map((c) => (typeof c === 'number' ? c : 255))
    : [255, 255, 255];
  const [r = 255, g = 255, b = 255] = color;
  const scope = isRec(track['scope']) ? track['scope'] : null;
  const invert = scope?.['invert'] === true;
  const ranges = propRanges(doc);
  const len = ranges.reduce((n, p) => n + p.len, 0);
  const decimate =
    typeof params['decimate'] === 'number' && params['decimate'] >= 1 ? Math.floor(params['decimate']) : 1;
  const count = Math.ceil(len / decimate);
  const lit = new Uint8Array(len);
  for (const p of dark ? [] : ranges) {
    const on = scope === null ? true : selects(scope['selection'], p) !== invert;
    if (on) lit.fill(1, p.first, p.first + p.len);
  }
  const rgb = params['format'] === 'rgb8';
  const bytes = new Uint8Array(count * (rgb ? 3 : 2));
  const view = new DataView(bytes.buffer);
  const c565 = rgb565(r, g, b);
  for (let k = 0; k < count; k += 1) {
    if (lit[k * decimate] !== 1) continue;
    if (rgb) bytes.set([r, g, b], k * 3);
    else view.setUint16(k * 2, c565, true);
  }
  const enc = new PixelStreamEncoder({
    streamId,
    encoding: 'raw',
    keyframeEvery: 1,
    epochLo,
    firstSeq: seq,
    sub: { firstPixel: 0, count, format: rgb ? FORMAT.rgb8 : FORMAT.rgb565, tap: 2, decimate },
  });
  return enc.encode(bytes, 0n);
}
