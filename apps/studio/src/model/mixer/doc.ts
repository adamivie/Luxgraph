/**
 * Read model of the mixer for Perform (basic, 07 §13, 05 M1): tracks with
 * inserts, sends, scope and clip slots; buses; groups (track kind `Group`);
 * the master. Canonical JSON of `lux-model::doc::mixer` (serde exact), read
 * defensively: the mirror is untrusted and older projects omit fields, so
 * every reader applies the serde defaults of the Rust model.
 *
 * The M1b strip reader (`shell/engine/docModel.ts`) stays the source for the
 * five strip fields the shell's inspector shows; this module covers the rest
 * and is what the Perform views use.
 *
 * Owner: design agent (Perform/Show views).
 */

import { type Command, type DocPath, type ParamPath } from '@/net';

import { type EntityId, type Json } from '../json';

/** `lux-model::BlendMode` serde names (05 §5.5), in declaration order. */
export const BLEND_MODE_NAMES = [
  'Normal',
  'Add',
  'Multiply',
  'Screen',
  'Max',
  'Min',
  'Subtract',
  'Difference',
  'Overlay',
  'SoftLight',
  'HardLight',
  'Exclusion',
  'Mask',
  'InverseMask',
  'AlphaMask',
  'Htp',
  'Ltp',
] as const;

export type BlendModeName = (typeof BLEND_MODE_NAMES)[number];
export type FaderTarget = 'Opacity' | 'Intensity';

/** JSON aliases accepted by serde (`Over` → Normal, `Lighten` → Max, `Darken` → Min). */
const BLEND_ALIASES: Readonly<Record<string, BlendModeName>> = { Over: 'Normal', Lighten: 'Max', Darken: 'Min' };

export interface ChannelStripDoc {
  readonly opacity: number;
  readonly intensity: number;
  readonly blend: BlendModeName;
  readonly mute: boolean;
  readonly solo: boolean;
  readonly solo_safe: boolean;
  readonly fader_target: FaderTarget;
  readonly evaluate_when_muted: boolean;
}

export interface InsertDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly graph: EntityId;
  readonly bypass: boolean;
  readonly mix: number;
}

export interface SendDoc {
  readonly amount: number;
  readonly tap: 'Pre' | 'Post';
  readonly enabled: boolean;
}

export interface SlotClipDoc {
  readonly clip: EntityId;
  readonly graph: EntityId;
  readonly name: string;
}

export interface ClipSlotDoc {
  readonly clip: SlotClipDoc | null;
  readonly has_stop: boolean;
}

export interface TrackDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly color: readonly [number, number, number];
  /** `TrackKind` JSON (`"Content"`, `{"Group": {children, folded}}`; shape owned by 05). */
  readonly kind: Json;
  readonly mixer: ChannelStripDoc;
  readonly inserts: readonly InsertDoc[];
  readonly sends: Readonly<Record<EntityId, SendDoc>>;
  readonly scope: Json;
  readonly clip_slots: readonly ClipSlotDoc[];
}

export interface BusDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly color: readonly [number, number, number];
  readonly inserts: readonly InsertDoc[];
  readonly mixer: ChannelStripDoc;
  readonly sends: Readonly<Record<EntityId, SendDoc>>;
}

export interface MasterDoc {
  readonly intensity: number;
  readonly inserts: readonly InsertDoc[];
  readonly bus_order: readonly EntityId[];
  readonly fade_to_black: { readonly time_s: number };
}

/** One strip row of the mixer in display order, with its group nesting depth. */
export interface MixerRow {
  readonly id: EntityId;
  /** 0 at top level; children of a group are one deeper. */
  readonly depth: number;
}

/** What Perform renders: strips in `track_order`, groups folded, buses, master. */
export interface MixerView {
  /** Every track in display order: `track_order`, each group followed by its children. */
  readonly tracks: readonly TrackDoc[];
  /** Display rows (same order as `tracks`), children of folded groups omitted. */
  readonly rows: readonly MixerRow[];
  /** Group track id → child track ids (05 groups). */
  readonly groups: ReadonlyMap<EntityId, readonly EntityId[]>;
  /** Folded groups. */
  readonly folded: ReadonlySet<EntityId>;
  /** Buses in `master.bus_order` (then any unlisted, by id). */
  readonly buses: readonly BusDoc[];
  readonly master: MasterDoc;
  /** Scene count = longest `clip_slots` (the grid is rectangular). */
  readonly scenes: number;
}

// ---- readers -------------------------------------------------------------------------------

/** 05 invariant M2 (`MAX_GROUP_DEPTH`). */
const MAX_GROUP_DEPTH = 8;

type Rec = Readonly<Record<string, unknown>>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

const num = (v: unknown, fallback: number): number => (typeof v === 'number' && Number.isFinite(v) ? v : fallback);
const str = (v: unknown, fallback = ''): string => (typeof v === 'string' ? v : fallback);
const bool = (v: unknown): boolean => v === true;
const ids = (v: unknown): EntityId[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);

/** Canonical JSON → `Json` (drops functions, symbols, non-finite numbers). */
function toJson(v: unknown): Json {
  if (v === null || typeof v === 'string' || typeof v === 'boolean') return v;
  if (typeof v === 'number') return Number.isFinite(v) ? v : null;
  if (Array.isArray(v)) return v.map(toJson);
  if (isRec(v)) {
    const out: Record<string, Json> = {};
    for (const [k, x] of Object.entries(v)) out[k] = toJson(x);
    return out;
  }
  return null;
}

export function readBlend(v: unknown): BlendModeName {
  if (typeof v !== 'string') return 'Add';
  const alias = BLEND_ALIASES[v];
  if (alias !== undefined) return alias;
  return (BLEND_MODE_NAMES as readonly string[]).includes(v) ? (v as BlendModeName) : 'Add';
}

function readColor(v: unknown): readonly [number, number, number] {
  if (Array.isArray(v) && v.length === 3 && v.every((c) => typeof c === 'number')) {
    const [r, g, b] = v.map((c: number) => Math.max(0, Math.min(255, Math.round(c))));
    return [r ?? 0, g ?? 0, b ?? 0];
  }
  return [140, 150, 176];
}

export function readStrip(v: unknown): ChannelStripDoc {
  const m = isRec(v) ? v : {};
  return {
    opacity: num(m['opacity'], 1),
    intensity: num(m['intensity'], 1),
    blend: readBlend(m['blend']),
    mute: bool(m['mute']),
    solo: bool(m['solo']),
    solo_safe: bool(m['solo_safe']),
    fader_target: m['fader_target'] === 'Intensity' ? 'Intensity' : 'Opacity',
    evaluate_when_muted: bool(m['evaluate_when_muted']),
  };
}

function readInserts(v: unknown): InsertDoc[] {
  if (!Array.isArray(v)) return [];
  return v.flatMap((raw): InsertDoc[] => {
    if (!isRec(raw) || typeof raw['id'] !== 'string' || typeof raw['graph'] !== 'string') return [];
    return [
      {
        id: raw['id'],
        name: str(raw['name']),
        graph: raw['graph'],
        bypass: bool(raw['bypass']),
        mix: num(raw['mix'], 1),
      },
    ];
  });
}

function readSends(v: unknown): Record<EntityId, SendDoc> {
  const out: Record<EntityId, SendDoc> = {};
  if (!isRec(v)) return out;
  for (const [bus, raw] of Object.entries(v)) {
    if (!isRec(raw)) continue;
    out[bus] = {
      amount: num(raw['amount'], 1),
      tap: raw['tap'] === 'Pre' ? 'Pre' : 'Post',
      enabled: raw['enabled'] !== false,
    };
  }
  return out;
}

function readSlots(v: unknown): ClipSlotDoc[] {
  if (!Array.isArray(v)) return [];
  return v.map((raw): ClipSlotDoc => {
    const s = isRec(raw) ? raw : {};
    const c = s['clip'];
    const clip =
      isRec(c) && typeof c['clip'] === 'string' && typeof c['graph'] === 'string'
        ? { clip: c['clip'], graph: c['graph'], name: str(c['name']) }
        : null;
    return { clip, has_stop: s['has_stop'] !== false };
  });
}

/** `TrackKind::Group` children and fold state, or null for content tracks. */
export function groupOf(kind: Json): { readonly children: readonly EntityId[]; readonly folded: boolean } | null {
  if (!isRec(kind)) return null;
  const g = kind['Group'];
  if (!isRec(g)) return null;
  return { children: ids(g['children']), folded: bool(g['folded']) };
}

function readTrack(id: EntityId, raw: unknown): TrackDoc {
  const t = isRec(raw) ? raw : {};
  return {
    id,
    name: str(t['name']) || `Track ${id.slice(-4)}`,
    color: readColor(t['color']),
    kind: toJson(t['kind'] ?? 'Content'),
    mixer: readStrip(t['mixer']),
    inserts: readInserts(t['inserts']),
    sends: readSends(t['sends']),
    scope: toJson(t['scope'] ?? null),
    clip_slots: readSlots(t['clip_slots']),
  };
}

function readBus(id: EntityId, raw: unknown): BusDoc {
  const b = isRec(raw) ? raw : {};
  return {
    id,
    name: str(b['name']) || `Bus ${id.slice(-4)}`,
    color: readColor(b['color']),
    inserts: readInserts(b['inserts']),
    mixer: readStrip(b['mixer']),
    sends: readSends(b['sends']),
  };
}

/** Ids in `order` that exist in `map` (first occurrence), then the rest sorted (stable). */
function ordered(map: Rec, order: readonly EntityId[]): EntityId[] {
  const seen = new Set<EntityId>();
  const out: EntityId[] = [];
  for (const id of order) {
    if (id in map && !seen.has(id)) {
      seen.add(id);
      out.push(id);
    }
  }
  for (const id of Object.keys(map).sort()) if (!seen.has(id)) out.push(id);
  return out;
}

/** The mixer section of a document mirror (or the section itself) as the Perform view model. */
export function readMixer(mixerJson: unknown): MixerView {
  const m = isRec(mixerJson) ? mixerJson : {};
  const tracksRaw = isRec(m['tracks']) ? m['tracks'] : {};
  const busesRaw = isRec(m['buses']) ? m['buses'] : {};
  const masterRaw = isRec(m['master']) ? m['master'] : {};

  const byId = new Map<EntityId, TrackDoc>();
  for (const id of Object.keys(tracksRaw)) byId.set(id, readTrack(id, tracksRaw[id]));

  const groups = new Map<EntityId, readonly EntityId[]>();
  const folded = new Set<EntityId>();
  const childIds = new Set<EntityId>();
  for (const t of byId.values()) {
    const g = groupOf(t.kind);
    if (g === null) continue;
    const children = g.children.filter((c) => byId.has(c) && c !== t.id);
    groups.set(t.id, children);
    if (g.folded) folded.add(t.id);
    for (const c of children) childIds.add(c);
  }

  // Top level: `track_order` minus group children (invariant M1), then unlisted non-children.
  const top = ordered(tracksRaw, ids(m['track_order'])).filter((id) => !childIds.has(id));
  const tracks: TrackDoc[] = [];
  const rows: MixerRow[] = [];
  const visited = new Set<EntityId>();
  const walk = (id: EntityId, depth: number, hidden: boolean): void => {
    const t = byId.get(id);
    // A track listed twice or a group cycle (invalid documents) is shown once.
    if (t === undefined || visited.has(id) || depth > MAX_GROUP_DEPTH) return;
    visited.add(id);
    tracks.push(t);
    if (!hidden) rows.push({ id, depth });
    for (const c of groups.get(id) ?? []) walk(c, depth + 1, hidden || folded.has(id));
  };
  for (const id of top) walk(id, 0, false);
  // Children whose group is missing still appear (at top level) rather than vanish.
  for (const id of [...byId.keys()].sort()) walk(id, 0, false);

  const busOrder = ids(masterRaw['bus_order']);
  const buses = ordered(busesRaw, busOrder).map((id) => readBus(id, busesRaw[id]));
  const ftb = isRec(masterRaw['fade_to_black']) ? masterRaw['fade_to_black'] : {};
  const master: MasterDoc = {
    intensity: num(masterRaw['intensity'], 1),
    inserts: readInserts(masterRaw['inserts']),
    bus_order: busOrder.filter((id) => id in busesRaw),
    fade_to_black: { time_s: num(ftb['time_s'], 2) },
  };

  return {
    tracks,
    rows,
    groups,
    folded,
    buses,
    master,
    scenes: tracks.reduce((n, t) => Math.max(n, t.clip_slots.length), 0),
  };
}

/** `#rrggbb` of a document `[u8; 3]` colour. */
export function mixerColor(c: readonly [number, number, number]): string {
  return `#${c
    .map((x) =>
      Math.max(0, Math.min(255, Math.round(x)))
        .toString(16)
        .padStart(2, '0'),
    )
    .join('')}`;
}

// ---- paths ---------------------------------------------------------------------------------

/** Strip fields with a document home. */
export type StripField = keyof ChannelStripDoc;
/** Strip fields that are also live parameters (`schema::doc_path_for_param`, tracks only). */
export type LiveStripField = 'opacity' | 'intensity' | 'mute' | 'blend';

/** Owner of an insert chain (`lux-model::InsertOwner`, adjacently tagged). */
export type InsertOwnerRef =
  | { readonly kind: 'track'; readonly id: EntityId }
  | { readonly kind: 'bus'; readonly id: EntityId }
  | { readonly kind: 'master' };
/** Owner of a send (`lux-model::SendOwner`). */
export type SendOwnerRef =
  { readonly kind: 'track'; readonly id: EntityId } | { readonly kind: 'bus'; readonly id: EntityId };

const esc = (seg: string): string => seg.replace(/~/g, '~0').replace(/\//g, '~1');

/** Document paths (`Set` targets) and live parameter paths of the mixer (01 §5.2). */
export const mixerPaths = {
  trackStrip: (track: EntityId, field: StripField): DocPath => `/mixer/tracks/${esc(track)}/mixer/${field}`,
  trackParam: (track: EntityId, field: LiveStripField): ParamPath => `/tracks/${esc(track)}/mixer/${field}`,
  busStrip: (bus: EntityId, field: StripField): DocPath => `/mixer/buses/${esc(bus)}/mixer/${field}`,
  masterIntensity: '/mixer/master/intensity' satisfies DocPath,
  masterIntensityParam: '/master/intensity' satisfies ParamPath,
  fadeToBlack: '/mixer/master/fade_to_black/time_s' satisfies DocPath,
  /** The whole insert chain (a `Set` of the reordered array moves an insert). */
  insertList: (owner: InsertOwnerRef): DocPath => `${ownerBase(owner)}/inserts`,
  insertField: (owner: InsertOwnerRef, index: number, field: 'bypass' | 'mix' | 'name'): DocPath =>
    `${ownerBase(owner)}/inserts/${String(index)}/${field}`,
  sendField: (owner: SendOwnerRef, bus: EntityId, field: keyof SendDoc): DocPath =>
    `${ownerBase(owner)}/sends/${esc(bus)}/${field}`,
  groupFolded: (group: EntityId): DocPath => `/mixer/tracks/${esc(group)}/kind/Group/folded`,
} as const;

function ownerBase(owner: InsertOwnerRef): string {
  switch (owner.kind) {
    case 'track':
      return `/mixer/tracks/${esc(owner.id)}`;
    case 'bus':
      return `/mixer/buses/${esc(owner.id)}`;
    case 'master':
      return '/mixer/master';
  }
}

/** Serde form of an insert owner (`{"kind":"track","id":…}` / `{"kind":"master"}`). */
export function insertOwnerJson(owner: InsertOwnerRef): Json {
  return owner.kind === 'master' ? { kind: 'master' } : { kind: owner.kind, id: owner.id };
}

// ---- commands ------------------------------------------------------------------------------

/** `MixerCommand` items for Perform (05 M1 set, `lux-commands::MixerCommand`, `op`-tagged). */
export type MixerCommand =
  | { readonly op: 'add_bus'; readonly bus: Partial<BusDoc> & Pick<BusDoc, 'name'>; readonly index?: number }
  | { readonly op: 'remove_bus'; readonly bus: EntityId }
  | {
      readonly op: 'set_send';
      readonly owner: Json;
      readonly bus: EntityId;
      readonly send: SendDoc | null;
    }
  | {
      readonly op: 'add_insert';
      readonly owner: Json;
      readonly insert: Partial<InsertDoc> & Pick<InsertDoc, 'graph'>;
      readonly index?: number;
    }
  | { readonly op: 'remove_insert'; readonly owner: Json; readonly insert: EntityId }
  | { readonly op: 'group_tracks'; readonly tracks: readonly EntityId[]; readonly group: Json }
  | { readonly op: 'ungroup'; readonly group: EntityId }
  | { readonly op: 'move_track'; readonly track: EntityId; readonly to: number }
  /** A new track (`Track` JSON; `id` optional) at `index` of `track_order` (append when absent). */
  | { readonly op: 'add_track'; readonly track: Json; readonly index?: number }
  /** A clip slot (`ClipSlot` JSON, default empty with stop) appended to (or inserted into) a track's grid. */
  | { readonly op: 'add_clip_slot'; readonly track: EntityId; readonly slot?: Json; readonly index?: number };

/** One `Command::Mixer` (`{"kind":"mixer","args":{"op":…}}`); `index` is omitted when absent. */
export function mixerCommand(cmd: MixerCommand): Command {
  return { kind: 'mixer', args: cmd };
}
