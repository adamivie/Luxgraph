/**
 * Opening graphs from elsewhere (B2 brief "per-track/clip graph selection
 * from Perform/Content"): the graph and focused instance of a track's fixed
 * clip, a clip slot, or an insert; where every graph plays (the graph
 * picker's groups); plus `useOpenGraph`, which navigates to Content, opens
 * the target in the editor store and selects it in the shell. Perform's
 * strips and clip grid call it (an "Edit graph" action on each), and
 * `reveal({k:'graph'|'node'})` routes through it.
 *
 * Owner: panels agent.
 */

import { useCallback } from 'react';

import { type EntityId, type GraphKind } from '@/model';
import { useNavigate } from '@/router';
import { MODES, type ShellServices, useServices } from '@/shell';

import { type FocusedInstance } from '../graphEditorStore';
import { graphStoreFor } from '../graphContext';

export interface GraphOpenRequest {
  readonly graph: EntityId;
  readonly instance: FocusedInstance;
  /** Node to select and frame after opening. */
  readonly node?: EntityId;
  /** Owner shown as the first crumb ("Track 2 › Clip Plasma"). */
  readonly ownerLabel?: string;
}

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

function str(v: unknown): string | null {
  return typeof v === 'string' ? v : null;
}

function mixerOf(view: unknown): Rec {
  return rec(rec(view)?.['mixer']) ?? {};
}

function trackOf(view: unknown, track: EntityId): Rec | null {
  return rec(rec(mixerOf(view)['tracks'])?.[track]);
}

function trackName(t: Rec, id: EntityId): string {
  const n = str(t['name']);
  return n === null || n === '' ? id : n;
}

function slotsOf(t: Rec): readonly unknown[] {
  return Array.isArray(t['clip_slots']) ? (t['clip_slots'] as unknown[]) : [];
}

function slotClip(slot: unknown): { readonly clip: EntityId; readonly graph: EntityId; readonly name: string } | null {
  const c = rec(rec(slot)?.['clip']);
  const clip = str(c?.['clip']);
  const graph = str(c?.['graph']);
  if (clip === null || graph === null) return null;
  return { clip, graph, name: str(c?.['name']) ?? '' };
}

/** The graph a track plays (its fixed clip, else its first filled clip slot), from the document view. */
export function graphOfTrack(view: unknown, track: EntityId): GraphOpenRequest | null {
  const t = trackOf(view, track);
  if (t === null) return null;
  const fc = rec(t['fixed_clip']);
  const clip = str(fc?.['clip']);
  const graph = str(fc?.['graph']);
  if (clip !== null && graph !== null)
    return { graph, instance: { kind: 'clip', track, clip }, ownerLabel: trackName(t, track) };
  const slots = slotsOf(t);
  for (let i = 0; i < slots.length; i++) if (slotClip(slots[i]) !== null) return graphOfClipSlot(view, track, i);
  return null;
}

/** The graph of a clip slot of a track. */
export function graphOfClipSlot(view: unknown, track: EntityId, slot: number): GraphOpenRequest | null {
  const t = trackOf(view, track);
  if (t === null) return null;
  const c = slotClip(slotsOf(t)[slot]);
  if (c === null) return null;
  const clipName = c.name === '' ? `Slot ${String(slot + 1)}` : c.name;
  return {
    graph: c.graph,
    instance: { kind: 'clip', track, clip: c.clip },
    ownerLabel: `${trackName(t, track)} › ${clipName}`,
  };
}

interface InsertSite {
  readonly insert: EntityId;
  readonly graph: EntityId;
  readonly name: string;
  readonly owner: string;
}

function insertsOf(owner: Rec | null, label: string): InsertSite[] {
  const list = Array.isArray(owner?.['inserts']) ? (owner['inserts'] as unknown[]) : [];
  const out: InsertSite[] = [];
  for (const raw of list) {
    const r = rec(raw);
    const insert = str(r?.['id']);
    const graph = str(r?.['graph']);
    if (insert === null || graph === null) continue;
    out.push({ insert, graph, name: str(r?.['name']) ?? '', owner: label });
  }
  return out;
}

/** Every insert of the mixer (tracks, buses, master) with its owner's display name. */
export function allInserts(view: unknown): readonly InsertSite[] {
  const m = mixerOf(view);
  const out: InsertSite[] = [];
  for (const [id, t] of Object.entries(rec(m['tracks']) ?? {})) {
    const r = rec(t);
    if (r !== null) out.push(...insertsOf(r, trackName(r, id)));
  }
  for (const [id, b] of Object.entries(rec(m['buses']) ?? {})) {
    const r = rec(b);
    if (r !== null) out.push(...insertsOf(r, trackName(r, id)));
  }
  out.push(...insertsOf(rec(m['master']), 'Master'));
  return out;
}

/** The Effect graph of an insert. */
export function graphOfInsert(view: unknown, insert: EntityId): GraphOpenRequest | null {
  const site = allInserts(view).find((s) => s.insert === insert);
  if (site === undefined) return null;
  const name = site.name === '' ? 'Insert' : site.name;
  return { graph: site.graph, instance: { kind: 'insert', insert }, ownerLabel: `${site.owner} › ${name}` };
}

/** One entry of the graph picker. */
export interface GraphPlace {
  readonly graph: EntityId;
  readonly name: string;
  readonly kind: GraphKind | null;
  readonly group: 'tracks' | 'clips' | 'inserts' | 'library' | 'unused';
  /** Where it plays ("Wash", "Wash › Slot 2", "Master › Glow"); empty for library / unused. */
  readonly where: string;
  readonly request: GraphOpenRequest;
}

export const PLACE_GROUP_LABELS: Readonly<Record<GraphPlace['group'], string>> = {
  tracks: 'Tracks',
  clips: 'Clip slots',
  inserts: 'Insert effects',
  library: 'Library',
  unused: 'Not playing',
};

const KINDS: ReadonlySet<string> = new Set(['Content', 'Effect', 'Library', 'Control']);

/** Every graph grouped by where it plays (a graph used in several places is listed at each). */
export function graphPlaces(view: unknown): readonly GraphPlace[] {
  const graphs = rec(rec(view)?.['graphs']) ?? {};
  const info = (id: EntityId): { readonly name: string; readonly kind: GraphKind | null } => {
    const g = rec(graphs[id]);
    const k = str(g?.['kind']);
    const n = str(g?.['name']);
    return { name: n === null || n === '' ? id : n, kind: k !== null && KINDS.has(k) ? (k as GraphKind) : null };
  };
  const used = new Set<EntityId>();
  const out: GraphPlace[] = [];
  const m = mixerOf(view);
  const order = Array.isArray(m['track_order'])
    ? (m['track_order'] as unknown[]).filter((x) => typeof x === 'string')
    : [];
  const trackIds = [...new Set([...order, ...Object.keys(rec(m['tracks']) ?? {}).sort()])];
  for (const tid of trackIds) {
    const t = trackOf(view, tid);
    if (t === null) continue;
    const fc = rec(t['fixed_clip']);
    const fg = str(fc?.['graph']);
    const fclip = str(fc?.['clip']);
    if (fg !== null && fclip !== null && graphs[fg] !== undefined) {
      used.add(fg);
      out.push({
        graph: fg,
        ...info(fg),
        group: 'tracks',
        where: trackName(t, tid),
        request: { graph: fg, instance: { kind: 'clip', track: tid, clip: fclip }, ownerLabel: trackName(t, tid) },
      });
    }
    slotsOf(t).forEach((_, i) => {
      const req = graphOfClipSlot(view, tid, i);
      if (req === null || graphs[req.graph] === undefined) return;
      used.add(req.graph);
      out.push({ graph: req.graph, ...info(req.graph), group: 'clips', where: req.ownerLabel ?? '', request: req });
    });
  }
  for (const s of allInserts(view)) {
    if (graphs[s.graph] === undefined) continue;
    used.add(s.graph);
    const req = graphOfInsert(view, s.insert);
    if (req === null) continue;
    out.push({ graph: s.graph, ...info(s.graph), group: 'inserts', where: req.ownerLabel ?? '', request: req });
  }
  for (const id of Object.keys(graphs).sort()) {
    const i = info(id);
    if (i.kind === 'Library') {
      out.push({ graph: id, ...i, group: 'library', where: '', request: { graph: id, instance: { kind: 'auto' } } });
    } else if (!used.has(id)) {
      out.push({ graph: id, ...i, group: 'unused', where: '', request: { graph: id, instance: { kind: 'auto' } } });
    }
  }
  return out;
}

/** `GraphOwner` JSON of a focused instance (`node_tap` / `graph.types` `instance`), null for auto. */
export function instanceJson(i: FocusedInstance): unknown {
  switch (i.kind) {
    case 'auto':
      return null;
    case 'clip':
      return { Clip: { track: i.track, clip: i.clip, voice: 0 } };
    case 'insert':
      return { Insert: { insert: i.insert } };
  }
}

/** Owner label of the last opened request per graph and window (breadcrumb first crumb). */
const ownerLabels = new WeakMap<ShellServices, Map<EntityId, string>>();

function labelsOf(services: ShellServices): Map<EntityId, string> {
  let m = ownerLabels.get(services);
  if (m === undefined) {
    m = new Map();
    ownerLabels.set(services, m);
  }
  return m;
}

/** The owner crumb of a graph opened through {@link useOpenGraph}, if any. */
export function ownerLabelOf(services: ShellServices, graph: EntityId): string | null {
  return labelsOf(services).get(graph) ?? null;
}

/** Opens `req` in the window's editor store and selects it in the shell (no navigation). */
export function openGraphIn(services: ShellServices, req: GraphOpenRequest): void {
  const store = graphStoreFor(services);
  if (req.ownerLabel === undefined) labelsOf(services).delete(req.graph);
  else labelsOf(services).set(req.graph, req.ownerLabel);
  store.getState().open({ root: req.graph, chain: [] }, { instance: req.instance });
  if (req.node !== undefined) store.getState().select({ nodes: [req.node] }, 'replace', req.node);
  services.ui
    .getState()
    .select(req.node === undefined ? { k: 'graph', id: req.graph } : { k: 'node', id: req.node, graph: req.graph });
}

/** Navigates to Content and opens `req`. */
export function useOpenGraph(): (req: GraphOpenRequest) => void {
  const services = useServices();
  const navigate = useNavigate();
  return useCallback(
    (req) => {
      openGraphIn(services, req);
      navigate(MODES.content.path);
    },
    [services, navigate],
  );
}
