/**
 * Mock expansion of `Command::Mixer` (`lux-commands::MixerCommand`, 05 M1)
 * into document sets, for the Perform views: sends, inserts, buses, track
 * order. Mirrors the engine's validation for the cases the Studio can send
 * (unknown bus / insert / track → error). Meters (`meters`, D1) and clip
 * state (`clips.state`, B10) payloads are derived from the document so the
 * Perform views have deterministic data under the mock.
 *
 * Owner: design agent.
 */

import { type Json } from '../../src/model/json';

type Rec = Record<string, unknown>;
interface Set {
  readonly path: string;
  readonly value: Json | undefined;
}

const list = (v: unknown): unknown[] => (Array.isArray(v) ? (v as unknown[]) : []);
const show = (v: unknown): string => (v === undefined ? 'undefined' : JSON.stringify(v));
const json = (v: unknown): Json => v as Json;

const isRec = (v: unknown): v is Rec => typeof v === 'object' && v !== null && !Array.isArray(v);
const esc = (s: string): string => s.replace(/~/g, '~0').replace(/\//g, '~1');

function mixerOf(doc: Readonly<Record<string, unknown>>): Rec {
  const m = doc['mixer'];
  if (!isRec(m)) throw new Error('document has no mixer');
  return m;
}

function ownerBase(doc: Readonly<Record<string, unknown>>, owner: unknown): { base: string; node: Rec } {
  const m = mixerOf(doc);
  if (!isRec(owner)) throw new Error('owner must be an object');
  if (owner['kind'] === 'master') {
    const master = m['master'];
    if (!isRec(master)) throw new Error('mixer has no master');
    return { base: '/mixer/master', node: master };
  }
  const id = owner['id'];
  if (typeof id !== 'string') throw new Error('owner id must be a string');
  const coll = owner['kind'] === 'track' ? 'tracks' : owner['kind'] === 'bus' ? 'buses' : null;
  if (coll === null) throw new Error(`unknown owner kind ${show(owner['kind'])}`);
  const items = m[coll];
  const node = isRec(items) ? items[id] : undefined;
  if (!isRec(node)) throw new Error(`unknown ${coll === 'tracks' ? 'track' : 'bus'} ${id}`);
  return { base: `/mixer/${coll}/${esc(id)}`, node };
}

let nextId = 1;
const freshId = (prefix: string): string => `${prefix}${String(nextId++)}`;

/** The sets of one mixer command, or null when `cmd` is not a mixer command. */
export function expandMixerCommand(doc: Readonly<Record<string, unknown>>, cmd: unknown): Set[] | null {
  if (!isRec(cmd) || cmd['kind'] !== 'mixer' || !isRec(cmd['args'])) return null;
  const a = cmd['args'];
  const m = mixerOf(doc);
  const op = typeof a['op'] === 'string' ? a['op'] : '';
  switch (op) {
    case 'set_send': {
      const { base } = ownerBase(doc, a['owner']);
      const bus = a['bus'];
      if (typeof bus !== 'string' || !isRec(m['buses']) || !isRec(m['buses'][bus]))
        throw new Error(`unknown bus ${show(bus)}`);
      const send = a['send'];
      return [{ path: `${base}/sends/${esc(bus)}`, value: send === null ? undefined : json(send) }];
    }
    case 'add_insert': {
      const { base, node } = ownerBase(doc, a['owner']);
      const items = list(node['inserts']);
      const raw = isRec(a['insert']) ? a['insert'] : {};
      if (typeof raw['graph'] !== 'string') throw new Error('insert needs a graph');
      const insert: Rec = { id: freshId('i'), name: '', bypass: false, mix: 1, ...raw };
      const at = typeof a['index'] === 'number' ? Math.min(items.length, a['index']) : items.length;
      return [{ path: `${base}/inserts`, value: json([...items.slice(0, at), insert, ...items.slice(at)]) }];
    }
    case 'remove_insert': {
      const { base, node } = ownerBase(doc, a['owner']);
      const items = list(node['inserts']);
      const next = items.filter((x) => !(isRec(x) && x['id'] === a['insert']));
      if (next.length === items.length) throw new Error(`unknown insert ${show(a['insert'])}`);
      return [{ path: `${base}/inserts`, value: json(next) }];
    }
    case 'add_bus': {
      const raw = isRec(a['bus']) ? a['bus'] : {};
      const id = typeof raw['id'] === 'string' ? raw['id'] : freshId('b');
      const master = isRec(m['master']) ? m['master'] : {};
      const order = list(master['bus_order']);
      return [
        {
          path: `/mixer/buses/${esc(id)}`,
          value: json({ name: 'Bus', color: [140, 150, 176], inserts: [], sends: {}, ...raw, id }),
        },
        { path: '/mixer/master/bus_order', value: json([...order, id]) },
      ];
    }
    case 'remove_bus': {
      const id = a['bus'];
      if (typeof id !== 'string' || !isRec(m['buses']) || !isRec(m['buses'][id]))
        throw new Error(`unknown bus ${show(id)}`);
      const master = isRec(m['master']) ? m['master'] : {};
      const order = list(master['bus_order']);
      return [
        { path: `/mixer/buses/${esc(id)}`, value: undefined },
        { path: '/mixer/master/bus_order', value: json(order.filter((x) => x !== id)) },
      ];
    }
    case 'add_track': {
      // `Track` JSON with serde defaults; `id` optional; appended to (or inserted into) track_order.
      const raw = isRec(a['track']) ? a['track'] : {};
      const id = typeof raw['id'] === 'string' ? raw['id'] : freshId('t');
      if (isRec(m['tracks']) && m['tracks'][id] !== undefined) throw new Error(`track ${id} already exists`);
      const graphs = isRec(doc['graphs']) ? doc['graphs'] : {};
      for (const slot of list(raw['clip_slots'])) {
        const clip = isRec(slot) ? slot['clip'] : null;
        if (isRec(clip) && (typeof clip['graph'] !== 'string' || graphs[clip['graph']] === undefined))
          throw new Error(`unknown graph ${show(isRec(clip) ? clip['graph'] : undefined)}`);
      }
      const order = list(m['track_order']);
      const at = typeof a['index'] === 'number' ? Math.max(0, Math.min(order.length, a['index'])) : order.length;
      const track = {
        name: '',
        color: [255, 255, 255],
        kind: 'Content',
        mixer: { opacity: 1, intensity: 1, blend: 'Normal', mute: false, solo: false },
        inserts: [],
        sends: {},
        clip_slots: [],
        ...raw,
        id,
      };
      return [
        { path: `/mixer/tracks/${esc(id)}`, value: json(track) },
        { path: '/mixer/track_order', value: json([...order.slice(0, at), id, ...order.slice(at)]) },
      ];
    }
    case 'add_clip_slot': {
      const id = a['track'];
      const t = typeof id === 'string' && isRec(m['tracks']) ? m['tracks'][id] : undefined;
      if (typeof id !== 'string' || !isRec(t)) throw new Error(`unknown track ${show(id)}`);
      const slots = list(t['clip_slots']);
      const slot = isRec(a['slot']) ? a['slot'] : { clip: null, has_stop: true };
      const clip = slot['clip'];
      const graphs = isRec(doc['graphs']) ? doc['graphs'] : {};
      if (isRec(clip) && (typeof clip['graph'] !== 'string' || graphs[clip['graph']] === undefined))
        throw new Error(`unknown graph ${show(clip['graph'])}`);
      const at = typeof a['index'] === 'number' ? Math.max(0, Math.min(slots.length, a['index'])) : slots.length;
      return [
        {
          path: `/mixer/tracks/${esc(id)}/clip_slots`,
          value: json([...slots.slice(0, at), { has_stop: true, ...slot }, ...slots.slice(at)]),
        },
      ];
    }
    case 'move_track': {
      const id = a['track'];
      const order = list(m['track_order']);
      if (typeof id !== 'string' || !order.includes(id)) throw new Error(`unknown track ${show(id)}`);
      const rest = order.filter((x) => x !== id);
      const to = typeof a['to'] === 'number' ? Math.max(0, Math.min(rest.length, a['to'])) : rest.length;
      return [{ path: '/mixer/track_order', value: json([...rest.slice(0, to), id, ...rest.slice(to)]) }];
    }
    default:
      throw new Error(`unsupported mixer op ${show(op)}`);
  }
}

function levels(mean: number, color: readonly [number, number, number]): Json {
  return { mean, peak: Math.min(1, mean * 1.15), color: [...color] };
}

/** A deterministic `meters` payload from the strip values (opacity × intensity, muted = 0). */
export function metersOf(doc: Readonly<Record<string, unknown>>, epoch: number): Json {
  const m = isRec(doc['mixer']) ? doc['mixer'] : {};
  const strips: Json[] = [];
  let sum = 0;
  for (const coll of ['tracks', 'buses'] as const) {
    const items = isRec(m[coll]) ? m[coll] : {};
    for (const [id, raw] of Object.entries(items)) {
      if (!isRec(raw)) continue;
      const s = isRec(raw['mixer']) ? raw['mixer'] : {};
      const o = typeof s['opacity'] === 'number' ? s['opacity'] : 1;
      const i = typeof s['intensity'] === 'number' ? s['intensity'] : 1;
      const mean = s['mute'] === true ? 0 : Math.min(1, 0.6 * o * i);
      if (coll === 'tracks') sum = Math.max(sum, mean);
      const c = list(raw['color']).map(Number);
      strips.push({
        path: `/${coll}/${id}`,
        levels: levels(mean, [(c[0] ?? 0) / 255, (c[1] ?? 0) / 255, (c[2] ?? 0) / 255]),
      });
    }
  }
  const master = isRec(m['master']) ? m['master'] : {};
  const mi = typeof master['intensity'] === 'number' ? master['intensity'] : 1;
  const msg: Record<string, Json> = {
    epoch,
    strips,
    master_pre: levels(sum, [1, 1, 1]),
    master_post: levels(sum * mi, [1, 1, 1]),
  };
  const power = powerMetersOf(doc, mi);
  if (power.length > 0) msg['power'] = power;
  return msg;
}

/**
 * Deterministic power meters (04 §6.5 `PsuMeter`, `MetersMsg.power`) of the document's PSUs
 * (`/stage/power`): each draws half its rating times the master intensity, never limited.
 */
export function powerMetersOf(doc: Readonly<Record<string, unknown>>, level: number): Json[] {
  const stage = isRec(doc['stage']) ? doc['stage'] : {};
  const power = isRec(stage['power']) ? stage['power'] : {};
  return list(power['psus']).flatMap((p) => {
    if (!isRec(p) || typeof p['id'] !== 'string') return [];
    const rated = typeof p['rated_a'] === 'number' ? p['rated_a'] : 0;
    const volts = typeof p['voltage_v'] === 'number' ? p['voltage_v'] : 5;
    const est = Math.round(rated * 0.5 * Math.max(0, level) * 1000) / 1000;
    return [{ psu: p['id'], est_a: est, out_a: est, gain_min: 1, limiting: false, est_w: est * volts }];
  });
}
