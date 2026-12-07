/**
 * Read model of the engine Document for the shell views, and the commands the
 * shell sends. This is the only place in `@/shell` that knows the canonical
 * JSON layout (M1a `lux-commands::view::snapshot`):
 *
 * ```text
 * { project: { name, … }, stage: { controllers: {id: Controller}, controller_order: [id], props, … },
 *   graphs: {id: Graph}, mixer: { tracks: {id: Track}, track_order: [id], master: { intensity } }, assets }
 * ```
 *
 * Document paths (`Set` targets) differ from live parameter paths: a track's
 * opacity is the doc path `/mixer/tracks/{t}/mixer/opacity` and the param path
 * `/tracks/{t}/mixer/opacity` (01 §5.2; the engine maps one to the other).
 *
 * Every reader is defensive: the document is untrusted JSON and fields may be
 * missing in older projects (serde defaults apply on the engine side).
 */

import { type Command, type DocPath, type ParamPath } from '@/net';

/** Blend modes of a channel strip (05 §5.5; M1 set from `lux-render::blend`). */
export const BLEND_MODES = ['Normal', 'Add', 'Multiply', 'Screen', 'Max'] as const;
export type BlendMode = (typeof BLEND_MODES)[number];

export const MIXER_FIELDS = ['opacity', 'intensity', 'blend', 'mute', 'solo'] as const;
export type MixerField = (typeof MIXER_FIELDS)[number];

export interface StripView {
  readonly opacity: number;
  readonly intensity: number;
  readonly blend: BlendMode;
  readonly mute: boolean;
  readonly solo: boolean;
}

export interface TrackView {
  readonly id: string;
  readonly name: string;
  /** `#rrggbb` from the Document's `[u8; 3]` colour (content colour, rendered as a glow chip). */
  readonly color: string;
  readonly mixer: StripView;
}

export type HealthState = 'Disabled' | 'Unknown' | 'Online' | 'Degraded' | 'Offline' | 'Stale' | 'SendOnly';

export interface ControllerView {
  readonly id: string;
  readonly name: string;
  readonly enabled: boolean;
  /** `10.0.0.5:6454`, `Virtual`, … */
  readonly endpoint: string;
  /** Protocol display name (`Art-Net`, `sACN`, `DDP`; an unknown variant's tag) or `—`. */
  readonly protocol: string;
  readonly ports: number;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function num(v: unknown, fallback: number): number {
  return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
}

function str(v: unknown, fallback: string): string {
  return typeof v === 'string' ? v : fallback;
}

function hex2(n: number): string {
  return Math.max(0, Math.min(255, Math.round(n)))
    .toString(16)
    .padStart(2, '0');
}

/** `[r, g, b]` (u8) → `#rrggbb`; anything else → null. */
export function colorFromDoc(v: unknown): string | null {
  if (!Array.isArray(v) || v.length !== 3 || !v.every((c) => typeof c === 'number')) return null;
  const [r, g, b] = v as [number, number, number];
  return `#${hex2(r)}${hex2(g)}${hex2(b)}`;
}

export function isBlendMode(v: unknown): v is BlendMode {
  return typeof v === 'string' && (BLEND_MODES as readonly string[]).includes(v);
}

function stripOf(raw: unknown): StripView {
  const m = isRecord(raw) ? raw : {};
  return {
    opacity: num(m['opacity'], 1),
    intensity: num(m['intensity'], 1),
    blend: isBlendMode(m['blend']) ? m['blend'] : 'Add',
    mute: m['mute'] === true,
    solo: m['solo'] === true,
  };
}

/** Ordered ids: those in `order` that exist, then the rest by key (stable). */
function ordered(map: Record<string, unknown>, order: unknown): string[] {
  const ids = Object.keys(map);
  const listed = Array.isArray(order) ? order.filter((id): id is string => typeof id === 'string' && id in map) : [];
  const seen = new Set(listed);
  return [...listed, ...ids.filter((id) => !seen.has(id)).sort()];
}

/** The `mixer` section of a document view. */
export function mixerOf(doc: unknown): unknown {
  return isRecord(doc) ? doc['mixer'] : undefined;
}

/** Tracks in layer order (`/mixer/track_order`). `fallbackColor` is used for tracks without a colour. */
export function tracksOf(mixer: unknown, fallbackColor: string): TrackView[] {
  if (!isRecord(mixer)) return [];
  const tracks = isRecord(mixer['tracks']) ? mixer['tracks'] : {};
  return ordered(tracks, mixer['track_order']).map((id) => {
    const t = isRecord(tracks[id]) ? tracks[id] : {};
    return {
      id,
      name: str(t['name'], '') || `Track ${id.slice(-4)}`,
      color: colorFromDoc(t['color']) ?? fallbackColor,
      mixer: stripOf(t['mixer']),
    };
  });
}

export function masterIntensityOf(mixer: unknown): number {
  if (!isRecord(mixer) || !isRecord(mixer['master'])) return 1;
  return num(mixer['master']['intensity'], 1);
}

function endpointOf(transport: unknown): string {
  if (transport === 'Virtual') return 'Virtual';
  if (!isRecord(transport)) return '—';
  const [kind] = Object.keys(transport);
  if (kind === undefined) return '—';
  const body = transport[kind];
  if (kind === 'Udp' && isRecord(body)) {
    const ip = str(body['ip'], '?');
    return typeof body['port'] === 'number' ? `${ip}:${String(body['port'])}` : ip;
  }
  if (isRecord(body) && typeof body['path'] === 'string') return `${kind} ${body['path']}`;
  return kind;
}

/** Display names of `ProtocolSettings` variants (01/04: Art-Net, sACN E1.31, DDP). */
const PROTOCOL_LABELS: Readonly<Record<string, string>> = { ArtNet: 'Art-Net', Sacn: 'sACN', Ddp: 'DDP' };

/**
 * `output.protocol` is `ProtocolSettings`, internally tagged by `type` with the
 * variant's settings alongside (`{ "type": "Sacn", "cid": …, … }`, lux-model
 * `doc/output.rs`). Unknown variants show their tag as is.
 */
function protocolOf(output: unknown): string {
  if (!isRecord(output)) return '—';
  const p = output['protocol'];
  if (!isRecord(p) || typeof p['type'] !== 'string' || p['type'] === '') return '—';
  return PROTOCOL_LABELS[p['type']] ?? p['type'];
}

/** The `stage` section of a document view. */
export function stageOf(doc: unknown): unknown {
  return isRecord(doc) ? doc['stage'] : undefined;
}

/** Controllers in `/stage/controller_order`. */
export function controllersOf(stage: unknown): ControllerView[] {
  if (!isRecord(stage)) return [];
  const map = isRecord(stage['controllers']) ? stage['controllers'] : {};
  return ordered(map, stage['controller_order']).map((id) => {
    const c = isRecord(map[id]) ? map[id] : {};
    return {
      id,
      name: str(c['name'], '') || `Controller ${id.slice(-4)}`,
      enabled: c['enabled'] !== false,
      endpoint: endpointOf(c['transport']),
      protocol: protocolOf(c['output']),
      ports: Array.isArray(c['ports']) ? c['ports'].length : 0,
    };
  });
}

/** Counts used by empty states and the browser panel. */
export interface DocSummary {
  readonly projectName: string | null;
  readonly props: number;
  readonly controllers: number;
  readonly graphs: number;
  readonly tracks: number;
}

function count(v: unknown): number {
  return isRecord(v) ? Object.keys(v).length : 0;
}

export function summarize(doc: unknown): DocSummary {
  if (!isRecord(doc)) return { projectName: null, props: 0, controllers: 0, graphs: 0, tracks: 0 };
  const project = isRecord(doc['project']) ? doc['project'] : {};
  const stage = isRecord(doc['stage']) ? doc['stage'] : {};
  const mixer = isRecord(doc['mixer']) ? doc['mixer'] : {};
  const name = str(project['name'], '');
  return {
    projectName: name === '' ? null : name,
    props: count(stage['props']),
    controllers: count(stage['controllers']),
    graphs: count(doc['graphs']),
    tracks: count(mixer['tracks']),
  };
}

/** Graph names by id (browser panel). */
export function graphsOf(doc: unknown): { readonly id: string; readonly name: string; readonly kind: string }[] {
  if (!isRecord(doc) || !isRecord(doc['graphs'])) return [];
  const graphs = doc['graphs'];
  return Object.keys(graphs)
    .sort()
    .map((id) => {
      const g = isRecord(graphs[id]) ? graphs[id] : {};
      const kind = g['kind'];
      return {
        id,
        name: str(g['name'], '') || `Graph ${id.slice(-4)}`,
        kind: typeof kind === 'string' ? kind : isRecord(kind) ? (Object.keys(kind)[0] ?? '') : '',
      };
    });
}

// ------------------------------------------------------------------ paths and commands

export const paths = {
  trackMixerDoc: (track: string, field: MixerField): DocPath => `/mixer/tracks/${track}/mixer/${field}`,
  trackMixerParam: (track: string, field: MixerField): ParamPath => `/tracks/${track}/mixer/${field}`,
  masterIntensityDoc: '/mixer/master/intensity' as DocPath,
  masterIntensityParam: '/master/intensity' as ParamPath,
  controllerEnabledDoc: (controller: string): DocPath => `/stage/controllers/${controller}/enabled`,
} as const;

/**
 * `Set` (01 §6.1). Serde form of `lux_commands::Command` (`tag = "kind"`,
 * `content = "args"`, `rename_all = "snake_case"`).
 */
export function setCommand(path: DocPath, value: unknown): Command {
  return { kind: 'set', args: { path, value } };
}

/** Writes `value` at a JSON pointer inside an immer draft (for `predict`, 07 §4.5). Missing parents are left alone. */
export function writeAtPointer(draft: unknown, pointer: DocPath, value: unknown): void {
  const tokens = pointer
    .split('/')
    .slice(1)
    .map((t) => t.replace(/~1/g, '/').replace(/~0/g, '~'));
  // Untrusted keys never reach the prototype chain (no prototype pollution through a crafted path).
  if (tokens.some((t) => t === '__proto__' || t === 'constructor' || t === 'prototype')) return;
  const last = tokens.pop();
  if (last === undefined) return;
  let cur: unknown = draft;
  for (const t of tokens) {
    if (!isRecord(cur) || !Object.hasOwn(cur, t)) return;
    cur = cur[t];
  }
  if (isRecord(cur)) cur[last] = value;
}
