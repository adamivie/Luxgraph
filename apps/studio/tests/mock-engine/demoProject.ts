/**
 * The mock engine's project model: a small canonical document in the shape the
 * M1 engine serves (`lux-model` canonical JSON: `/mixer/tracks/{id}/mixer/…`,
 * `/stage/controllers/…`, `/graphs/…`) and the live-parameter → document path
 * mapping of `lux-commands` `schema::doc_path_for_param` (01 §5.5).
 */

type Json = unknown;

function isRec(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** `lux_model::BlendMode::M0`: the slot-index order of `/tracks/{t}/mixer/blend`. */
export const BLEND_MODES = ['Normal', 'Add', 'Multiply', 'Screen', 'Max'] as const;

/** A small M1-shaped project: three tracks, two controllers. */
export function demoDocument(name = 'Demo Show'): Record<string, Json> {
  const track = (id: string, trackName: string, color: [number, number, number], opacity: number) => ({
    id,
    name: trackName,
    color,
    source: null,
    mixer: { opacity, intensity: 1, blend: 'Normal', mute: false, solo: false },
  });
  return {
    project: { name, notes: '' },
    stage: {
      props: {
        p1: {
          id: 'p1',
          name: 'Truss',
          model: { type: 'Line', nodes: 50, strings: 1, length_m: 2, spacing: 'Centers' },
          transform: { translation: [0, 2, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
        },
      },
      controllers: {
        c1: {
          id: 'c1',
          name: 'Stage left',
          enabled: true,
          transport: { Udp: { ip: '10.0.0.21', port: 6454 } },
          output: { protocol: { type: 'ArtNet', sync: true }, brightness: 1 },
          ports: [
            {
              index: 0,
              ic: 'ws2811',
              max_pixels: 1024,
              runs: [{ String: { emitter: { Prop: 'p1' }, string: 0, nodes: null, mirror: false } }],
            },
            { index: 1, ic: 'ws2812b', max_pixels: 1024, runs: [] },
          ],
        },
        c2: {
          id: 'c2',
          name: 'Backdrop',
          enabled: false,
          transport: 'Virtual',
          output: { protocol: { type: 'Ddp' }, brightness: 1 },
          ports: [{ index: 0, ic: 'ws2812b', addressing: 'PortNative', runs: [] }],
        },
      },
      controller_order: ['c1', 'c2'],
    },
    graphs: { g1: { name: 'Plasma', kind: 'Content', nodes: {} } },
    mixer: {
      tracks: {
        t1: track('t1', 'Wash', [255, 120, 40], 0.8),
        t2: track('t2', 'Beams', [60, 160, 255], 1),
        t3: track('t3', 'Strobe', [240, 240, 255], 0.5),
      },
      track_order: ['t1', 't2', 't3'],
      master: { intensity: 1 },
    },
    assets: {},
  };
}

/** The document `project.new` creates (`lux-persist` `store::create`): no tracks, no stage. */
export function emptyDocument(name: string): Record<string, Json> {
  return {
    project: { name, notes: '' },
    stage: { props: {}, controllers: {}, controller_order: [] },
    graphs: {},
    mixer: { tracks: {}, track_order: [], master: { intensity: 1 } },
    assets: {},
  };
}

/** How a live value becomes a document value (`schema::LiveToDoc`). */
export type LiveToDoc = 'same' | 'bool' | 'blend';

export interface DocBinding {
  readonly doc: string;
  readonly conv: LiveToDoc;
}

function has(doc: Record<string, Json>, ...keys: string[]): boolean {
  let cur: unknown = doc;
  for (const k of keys) {
    if (!isRec(cur) || !(k in cur)) return false;
    cur = cur[k];
  }
  return true;
}

/**
 * `schema::doc_path_for_param`: the document path behind a live parameter, or
 * null when `param` is not a document-backed live parameter of `doc`.
 */
export function docBindingOf(doc: Record<string, Json>, param: string): DocBinding | null {
  const segs = param.split('/').slice(1);
  const [a, b, c, d, e, f, g, h, i] = segs;
  if (segs.length === 2 && a === 'master' && b === 'intensity') return { doc: '/mixer/master/intensity', conv: 'same' };
  if (segs.length === 4 && a === 'tracks' && b !== undefined && c === 'mixer' && d !== undefined) {
    if (!has(doc, 'mixer', 'tracks', b)) return null;
    const conv: LiveToDoc | null =
      d === 'opacity' || d === 'intensity' ? 'same' : d === 'mute' ? 'bool' : d === 'blend' ? 'blend' : null;
    return conv === null ? null : { doc: `/mixer/tracks/${b}/mixer/${d}`, conv };
  }
  if (
    segs.length === 9 &&
    a === 'tracks' &&
    c === 'clips' &&
    e === 'graph' &&
    f === 'nodes' &&
    h === 'params' &&
    b !== undefined &&
    d !== undefined &&
    g !== undefined &&
    i !== undefined
  ) {
    const track = (doc['mixer'] as { tracks?: Record<string, { fixed_clip?: { clip?: string; graph?: string } }> })
      .tracks?.[b];
    const fc = track?.fixed_clip;
    if (fc?.clip !== d || fc.graph === undefined || !has(doc, 'graphs', fc.graph, 'nodes', g)) return null;
    return { doc: `/graphs/${fc.graph}/nodes/${g}/params/${i}`, conv: 'same' };
  }
  if (segs.length === 3 && a === 'outputs' && b !== undefined && c === 'brightness') {
    if (!has(doc, 'stage', 'controllers', b)) return null;
    return { doc: `/stage/controllers/${b}/output/brightness`, conv: 'same' };
  }
  return null;
}

/** `LiveToDoc::convert`; undefined when the value cannot be represented in the document. */
export function convertLive(conv: LiveToDoc, v: Json): Json {
  switch (conv) {
    case 'same':
      return v;
    case 'bool':
      if (typeof v === 'boolean') return v;
      return typeof v === 'number' ? v > 0.5 : undefined;
    case 'blend':
      if (typeof v === 'string') return v;
      return typeof v === 'number' && Number.isInteger(v) ? BLEND_MODES[v] : undefined;
  }
}

/** The live slots the M1 compile assigns (mixer strips, then master), in `ctl.slots` order. */
export function liveSlotsOf(doc: Record<string, Json>): { readonly path: string; readonly len: number }[] {
  const mixer = isRec(doc['mixer']) ? doc['mixer'] : {};
  const order = Array.isArray(mixer['track_order']) ? mixer['track_order'].filter((t) => typeof t === 'string') : [];
  const out: { path: string; len: number }[] = [];
  for (const t of order) {
    for (const field of ['opacity', 'intensity', 'blend', 'mute'])
      out.push({ path: `/tracks/${t}/mixer/${field}`, len: 1 });
  }
  out.push({ path: '/master/intensity', len: 1 });
  return out;
}
