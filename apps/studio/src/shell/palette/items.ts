/**
 * Search palette providers and ranking (07 §6.4). Providers in M1: actions,
 * document entities (tracks, controllers) and parameters (track mixer params
 * by label and path). Prefixes narrow: `>` actions, `@` entities, `#`
 * parameters by label, `/` parameters by path.
 */

import { type WorkspaceMode } from '@/state';

import { bestScore, recencyBoost } from '../commands/fuzzy';
import { type ActionCtx, type CommandRegistry } from '../commands/registry';
import { type ControllerView, MIXER_FIELDS, paths, type TrackView } from '../engine/docModel';

export type PaletteItemKind = 'action' | 'track' | 'controller' | 'param';

export interface PaletteItem {
  /** Unique; also the recency key. */
  readonly key: string;
  readonly kind: PaletteItemKind;
  readonly label: string;
  /** Group / location shown under the label. */
  readonly breadcrumb: string;
  /** Effective chord of an action (normalised; displayed per platform). */
  readonly chord?: string;
  readonly disabled: boolean;
  /** Texts searched besides the label. */
  readonly terms: readonly string[];
  /** Modes in which this item ranks higher (context boost). */
  readonly boostIn?: readonly WorkspaceMode[];
  /** What happens on Enter / click. */
  readonly target:
    | { readonly t: 'action'; readonly id: string }
    | { readonly t: 'track'; readonly id: string }
    | { readonly t: 'controller'; readonly id: string }
    | { readonly t: 'param'; readonly track: string; readonly path: string };
}

export type PaletteFilter = 'all' | 'actions' | 'entities' | 'params' | 'paths';

export function parseQuery(raw: string): { readonly scope: PaletteFilter; readonly text: string } {
  const trimmed = raw.trimStart();
  const first = trimmed.charAt(0);
  const rest = trimmed.slice(1);
  if (first === '>') return { scope: 'actions', text: rest };
  if (first === '@') return { scope: 'entities', text: rest };
  if (first === '#') return { scope: 'params', text: rest };
  // A path query keeps its leading slash.
  if (first === '/') return { scope: 'paths', text: trimmed };
  return { scope: 'all', text: raw };
}

const GROUP_LABELS: Readonly<Record<string, string>> = {
  file: 'File',
  edit: 'Edit',
  view: 'View',
  graph: 'Graph',
  stage: 'Stage',
  session: 'Transport',
  mixer: 'Mixer',
  arrange: 'Arrange',
  output: 'Output',
  safety: 'Safety',
  help: 'Help',
};

const PARAM_LABELS: Readonly<Record<(typeof MIXER_FIELDS)[number], string>> = {
  opacity: 'Opacity',
  intensity: 'Intensity',
  blend: 'Blend mode',
  mute: 'Mute',
  solo: 'Solo',
};

export interface PaletteSources {
  readonly registry: CommandRegistry;
  readonly ctx: ActionCtx;
  readonly tracks: readonly TrackView[];
  readonly controllers: readonly ControllerView[];
}

export function collectItems({ registry, ctx, tracks, controllers }: PaletteSources): PaletteItem[] {
  const items: PaletteItem[] = [];
  for (const a of registry.list()) {
    if (!registry.isListed(a, ctx)) continue;
    const chord = registry.keysOf(a.id)[0];
    items.push({
      key: `action:${a.id}`,
      kind: 'action',
      label: a.label,
      breadcrumb: GROUP_LABELS[a.group] ?? a.group,
      ...(chord === undefined ? {} : { chord }),
      disabled: !registry.isEnabled(a.id, ctx),
      terms: [...(a.keywords ?? []), a.id],
      ...(a.scope !== undefined && a.scope !== 'global'
        ? { boostIn: typeof a.scope === 'string' ? [a.scope] : a.scope }
        : {}),
      target: { t: 'action', id: a.id },
    });
  }
  for (const t of tracks) {
    items.push({
      key: `track:${t.id}`,
      kind: 'track',
      label: t.name,
      breadcrumb: 'Track · Perform',
      disabled: false,
      terms: ['track', t.id],
      boostIn: ['perform', 'arrange'],
      target: { t: 'track', id: t.id },
    });
    for (const f of MIXER_FIELDS) {
      const path = paths.trackMixerParam(t.id, f);
      items.push({
        key: `param:${path}`,
        kind: 'param',
        label: `${t.name} · ${PARAM_LABELS[f]}`,
        breadcrumb: path,
        disabled: false,
        terms: [path, f],
        boostIn: ['perform'],
        target: { t: 'param', track: t.id, path },
      });
    }
  }
  for (const c of controllers) {
    items.push({
      key: `controller:${c.id}`,
      kind: 'controller',
      label: c.name,
      breadcrumb: `Controller · ${c.endpoint}`,
      disabled: false,
      terms: ['controller', 'device', c.endpoint, c.protocol, c.id],
      boostIn: ['output'],
      target: { t: 'controller', id: c.id },
    });
  }
  return items;
}

function matchesFilter(item: PaletteItem, filter: PaletteFilter): boolean {
  switch (filter) {
    case 'all':
      return true;
    case 'actions':
      return item.kind === 'action';
    case 'entities':
      return item.kind === 'track' || item.kind === 'controller';
    case 'params':
    case 'paths':
      return item.kind === 'param';
  }
}

export interface RankedItem {
  readonly item: PaletteItem;
  readonly score: number;
  /** Matched label character indices (for highlighting). */
  readonly indices: readonly number[];
}

/**
 * Ranks items for a query: fuzzy score × recency × context boost; disabled
 * actions sink below enabled ones. With an empty query, recent items come
 * first, then actions in registry order (parameters are only listed when
 * asked for, there are many).
 */
export function rankItems(
  items: readonly PaletteItem[],
  rawQuery: string,
  mode: WorkspaceMode,
  recent: readonly string[],
  limit = 60,
): RankedItem[] {
  const { scope: filter, text } = parseQuery(rawQuery);
  const out: RankedItem[] = [];
  const empty = text.trim() === '' || (filter === 'paths' && text.trim() === '/');
  for (const item of items) {
    if (!matchesFilter(item, filter)) continue;
    if (empty) {
      if (filter === 'all' && item.kind === 'param') continue;
      const r = recent.indexOf(item.key);
      const base = r >= 0 ? 1000 - r : item.kind === 'action' ? 0 : -1;
      out.push({ item, score: base - (item.disabled ? 2000 : 0), indices: [] });
      continue;
    }
    const texts = filter === 'paths' ? [item.breadcrumb] : [item.label, item.breadcrumb, ...item.terms];
    const m = bestScore(text, texts);
    if (m === null) continue;
    const boost = item.boostIn?.includes(mode) === true ? 1.2 : 1;
    const score = m.score * recencyBoost(recent, item.key) * boost - (item.disabled ? 1000 : 0);
    out.push({ item, score, indices: filter === 'paths' ? [] : m.indices });
  }
  out.sort((a, b) => b.score - a.score);
  return out.slice(0, limit);
}
