/**
 * Node preset library (07 §8.9, 02 §16.1 `NodePreset`): named value sets per
 * node type, applied with `apply_node_preset` (one undo entry). The engine has
 * no project-level node preset store in M1 (B2 doc §3.6 gap), so the library
 * lives in the Studio prefs, keyed by node type; graph presets with a
 * single-node scope are listed alongside.
 *
 * Owner: panels agent.
 */

import { type Json } from '@/model';
import { type Prefs } from '@/shell';

export interface NodePresetEntry {
  readonly id: string;
  readonly name: string;
  readonly ty: string;
  readonly values: Readonly<Record<string, Json | null>>;
}

export interface NodePresetLibrary {
  readonly list: (ty: string) => readonly NodePresetEntry[];
  readonly save: (entry: Omit<NodePresetEntry, 'id'>) => NodePresetEntry;
  readonly remove: (id: string) => void;
  readonly subscribe: (fn: () => void) => () => void;
}

export const NODE_PRESETS_PREF = 'graph.nodePresets';

/** Longest preset name kept (longer names are truncated, never refused). */
export const PRESET_NAME_MAX = 64;

function isRecord(v: unknown): v is Readonly<Record<string, unknown>> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function isJson(v: unknown): v is Json {
  if (v === null || typeof v === 'boolean' || typeof v === 'string') return true;
  if (typeof v === 'number') return Number.isFinite(v);
  if (Array.isArray(v)) return v.every(isJson);
  if (isRecord(v)) return Object.values(v).every(isJson);
  return false;
}

function parseEntry(v: unknown): NodePresetEntry | null {
  if (!isRecord(v)) return null;
  const { id, name, ty, values } = v;
  if (typeof id !== 'string' || typeof name !== 'string' || typeof ty !== 'string' || !isRecord(values)) return null;
  const out: Record<string, Json | null> = {};
  for (const [k, value] of Object.entries(values)) {
    if (!isJson(value)) return null;
    out[k] = value;
  }
  return { id, name, ty, values: out };
}

/** Parses the stored list; malformed entries are skipped (a damaged pref never hides the rest). */
export function parseNodePresets(raw: unknown): readonly NodePresetEntry[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  return raw.flatMap((v) => {
    const e = parseEntry(v);
    return e === null ? [] : [e];
  });
}

/** The library over a prefs store (`get`/`set` of `graph.nodePresets`). */
export function createNodePresetLibrary(
  prefs: Prefs,
  mint: () => string = () => crypto.randomUUID(),
): NodePresetLibrary {
  const read = (): readonly NodePresetEntry[] => prefs.get(NODE_PRESETS_PREF, parseNodePresets, []);
  // `list` must return the same array until the pref changes (`useSyncExternalStore` snapshots).
  const cache = new Map<string, readonly NodePresetEntry[]>();
  prefs.subscribe((key) => {
    if (key === NODE_PRESETS_PREF) cache.clear();
  });
  return {
    list: (ty) => {
      const hit = cache.get(ty);
      if (hit !== undefined) return hit;
      const list = read()
        .filter((e) => e.ty === ty)
        .toSorted((a, b) => a.name.localeCompare(b.name));
      cache.set(ty, list);
      return list;
    },
    save: (entry) => {
      const name = entry.name.trim().slice(0, PRESET_NAME_MAX) || 'Preset';
      const saved: NodePresetEntry = { id: mint(), name, ty: entry.ty, values: { ...entry.values } };
      cache.clear();
      prefs.set(NODE_PRESETS_PREF, [...read(), saved]);
      return saved;
    },
    remove: (id) => {
      cache.clear();
      prefs.set(
        NODE_PRESETS_PREF,
        read().filter((e) => e.id !== id),
      );
    },
    subscribe: (fn) =>
      prefs.subscribe((key) => {
        if (key === NODE_PRESETS_PREF) fn();
      }),
  };
}
