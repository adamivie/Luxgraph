/**
 * Node presets (07 §8.9, 02 §16.1 `NodePreset`): named value sets per node
 * type, applied with `apply_node_preset` (one undo entry).
 *
 * Since M1c-C1 X4 the library lives in the document, `/project/node_presets`
 * (feature `node_presets.v1`): it travels with the show and every Studio
 * connected to it sees the same presets. Saves and deletes are the
 * `save_node_preset` / `delete_node_preset` project commands (one undo entry
 * each, `model/graph/nodePresetDoc.ts`).
 *
 * Before C1 the library lived in the Studio prefs (`graph.nodePresets`). That
 * pref is now only read: as the list shown against an engine without the
 * feature, and as the source of the one-time import into each project
 * ({@link migrationPlan}, {@link runNodePresetMigration}). It is never
 * written again, so a second project also receives the user's presets once.
 *
 * Owner: nodeeditor agent (M1c-C1; panels agent in B2).
 */

import { type Json, newUlid, type NodePresetDoc, readNodePresets, saveNodePresetCommand } from '@/model';
import { hasPermission, type Prefs, type ShellServices } from '@/shell';
import { type EngineSync, type StudioStore } from '@/state';

import { GRAPH_FEATURES, hasGraphFeature } from '../graphFeatures';

/** The prefs key of the pre-C1 library (read-only since C1). */
export const NODE_PRESETS_PREF = 'graph.nodePresets';
/** Project ids whose document already received the prefs library (one-time import). */
export const NODE_PRESETS_MIGRATED_PREF = 'graph.nodePresets.migratedProjects';
/** `NODE_PRESET_NAME_MAX` of `lux-commands` (UTF-8 bytes). */
export const NODE_PRESET_NAME_MAX_BYTES = 256;
/** The undo label of the one-time import. */
export const IMPORT_LABEL = 'Import node presets';

/** A source of node presets for one node type (document or legacy prefs). */
export interface NodePresetSource {
  /** The presets of `ty` in library order (same array until the source changes). */
  readonly list: (ty: string) => readonly NodePresetDoc[];
  readonly subscribe: (fn: () => void) => () => void;
}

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

function parseEntry(v: unknown): NodePresetDoc | null {
  if (!isRecord(v)) return null;
  const { id, name, ty, values } = v;
  if (typeof id !== 'string' || typeof name !== 'string' || typeof ty !== 'string' || !isRecord(values)) return null;
  const out: Record<string, Json | null> = {};
  for (const [k, value] of Object.entries(values)) {
    if (!isJson(value)) return null;
    out[k] = value;
  }
  return { id, name, ty, tags: [], values: out };
}

/** Parses the stored pre-C1 list; malformed entries are skipped (a damaged pref never hides the rest). */
export function parseNodePresets(raw: unknown): readonly NodePresetDoc[] | undefined {
  if (!Array.isArray(raw)) return undefined;
  return raw.flatMap((v) => {
    const e = parseEntry(v);
    return e === null ? [] : [e];
  });
}

/** The pre-C1 prefs library, read-only. */
export function readLegacyNodePresets(prefs: Prefs): readonly NodePresetDoc[] {
  return prefs.get(NODE_PRESETS_PREF, parseNodePresets, []);
}

function parseIds(raw: unknown): readonly string[] | undefined {
  return Array.isArray(raw) ? raw.filter((x): x is string => typeof x === 'string') : undefined;
}

/** The project ids that already received the prefs library. */
export function migratedProjects(prefs: Prefs): readonly string[] {
  return prefs.get(NODE_PRESETS_MIGRATED_PREF, parseIds, []);
}

/** Byte length of a preset name as the engine counts it (UTF-8). */
export function nameBytes(name: string): number {
  return new TextEncoder().encode(name).length;
}

/** Why a preset name is refused (null: valid): 1–256 UTF-8 bytes after trimming. */
export function presetNameError(name: string): string | null {
  const t = name.trim();
  if (t === '') return 'Name the preset.';
  if (nameBytes(t) > NODE_PRESET_NAME_MAX_BYTES)
    return `The name is ${String(nameBytes(t))} bytes; at most ${String(NODE_PRESET_NAME_MAX_BYTES)} fit.`;
  return null;
}

/** Order-independent canonical JSON (dedupe of equal value sets). */
function canonical(v: Json | null): string {
  if (v === null || typeof v !== 'object') return JSON.stringify(v);
  if (Array.isArray(v)) return `[${(v as readonly Json[]).map(canonical).join(',')}]`;
  const r = v as Readonly<Record<string, Json>>;
  const keys = Object.keys(r).sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${canonical(r[k] ?? null)}`).join(',')}}`;
}

function presetKey(p: Pick<NodePresetDoc, 'ty' | 'name' | 'values'>): string {
  return `${p.ty}\u0000${p.name}\u0000${canonical(p.values)}`;
}

/**
 * The presets the one-time import saves into a project: the legacy entries
 * that are not already in the document with equal `(ty, name, values)`, with
 * fresh ids (and duplicates within the legacy list dropped).
 */
export function migrationPlan(
  legacy: readonly NodePresetDoc[],
  doc: readonly NodePresetDoc[],
  mint: () => string = newUlid,
): readonly NodePresetDoc[] {
  const seen = new Set(doc.map(presetKey));
  const out: NodePresetDoc[] = [];
  for (const p of legacy) {
    const name = p.name.trim();
    if (presetNameError(name) !== null) continue;
    const entry: NodePresetDoc = { id: mint(), ty: p.ty, name, tags: p.tags, values: p.values };
    const key = presetKey(entry);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(entry);
  }
  return out;
}

/** The project id of the open document (`/project/id`), or null before the first snapshot. */
export function projectIdOf(view: unknown): string | null {
  if (!isRecord(view)) return null;
  const project = view['project'];
  if (!isRecord(project)) return null;
  const id = project['id'];
  return typeof id === 'string' && id !== '' ? id : null;
}

/** The document library as a source, memoized per `/project` value of the mirror. */
export function documentPresetSource(store: StudioStore): NodePresetSource {
  let project: unknown = undefined;
  const cache = new Map<string, readonly NodePresetDoc[]>();
  return {
    list: (ty) => {
      const view = store.getState().doc.view;
      if (view['project'] !== project) {
        project = view['project'];
        cache.clear();
      }
      let hit = cache.get(ty);
      if (hit === undefined) {
        hit = readNodePresets(view, ty);
        cache.set(ty, hit);
      }
      return hit;
    },
    subscribe: (fn) =>
      store.subscribe((s, prev) => {
        if (s.doc.view['project'] !== prev.doc.view['project']) fn();
      }),
  };
}

/** The pre-C1 prefs library as a read-only source (sorted by name, as B2 listed it). */
export function legacyPresetSource(prefs: Prefs): NodePresetSource {
  const cache = new Map<string, readonly NodePresetDoc[]>();
  prefs.subscribe((key) => {
    if (key === NODE_PRESETS_PREF) cache.clear();
  });
  return {
    list: (ty) => {
      let hit = cache.get(ty);
      if (hit === undefined) {
        hit = readLegacyNodePresets(prefs)
          .filter((e) => e.ty === ty)
          .toSorted((a, b) => a.name.localeCompare(b.name));
        cache.set(ty, hit);
      }
      return hit;
    },
    subscribe: (fn) =>
      prefs.subscribe((key) => {
        if (key === NODE_PRESETS_PREF) fn();
      }),
  };
}

const sources = new WeakMap<ShellServices, NodePresetSource>();

/**
 * The window's node presets: the document library while the session
 * negotiated `node_presets.v1`, else the read-only prefs library.
 */
export function nodePresetSourceFor(services: ShellServices): NodePresetSource {
  let s = sources.get(services);
  if (s === undefined) {
    const doc = documentPresetSource(services.store);
    const legacy = legacyPresetSource(services.prefs);
    const pick = (): NodePresetSource => (hasGraphFeature(services, GRAPH_FEATURES.nodePresets) ? doc : legacy);
    s = {
      list: (ty) => pick().list(ty),
      subscribe: (fn) => {
        const a = doc.subscribe(fn);
        const b = legacy.subscribe(fn);
        const c = services.store.subscribe((st, prev) => {
          if (st.conn.session !== prev.conn.session) fn();
        });
        return () => {
          a();
          b();
          c();
        };
      },
    };
    sources.set(services, s);
  }
  return s;
}

/** Why the one-time import cannot run now (null: it can). */
/** What the one-time import needs of the shell (narrow, so tests can drive it). */
export type MigrationServices = Pick<ShellServices, 'store' | 'prefs' | 'toasts'> & {
  readonly host: { readonly connection: { readonly sync: Pick<EngineSync, 'submit'> } | null };
};

function migrationBlock(services: MigrationServices): string | null {
  const st = services.store.getState();
  if (!hasGraphFeature(services, GRAPH_FEATURES.nodePresets)) return 'feature';
  if (st.conn.state.kind !== 'live') return 'offline';
  if (st.ui.mode === 'show') return 'show mode';
  if ((st.status.engine?.show_lock ?? null) !== null && !hasPermission(st.conn.session?.permissions ?? [], 'show_lock'))
    return 'show lock';
  if (!hasPermission(st.conn.session?.permissions ?? [], 'doc.edit')) return 'permission';
  return null;
}

const running = new WeakMap<MigrationServices, string>();

/**
 * Imports the prefs library into the open project once (M1c-C1 X4): one
 * envelope of `save_node_preset` × N labelled "Import node presets" (one undo
 * entry), skipping presets already present. The project id is then recorded
 * so the import never repeats there. Resolves the number of presets saved,
 * or null when it did not run (conditions not met, already done, or failed).
 */
export async function runNodePresetMigration(services: MigrationServices): Promise<number | null> {
  if (migrationBlock(services) !== null) return null;
  const view = services.store.getState().doc.view;
  const project = projectIdOf(view);
  if (project === null || migratedProjects(services.prefs).includes(project)) return null;
  const legacy = readLegacyNodePresets(services.prefs);
  if (legacy.length === 0) return null;
  if (running.get(services) === project) return null;
  const sync = services.host.connection?.sync;
  if (sync === undefined) return null;
  running.set(services, project);
  const mark = (): void => {
    const done = migratedProjects(services.prefs);
    if (!done.includes(project)) services.prefs.set(NODE_PRESETS_MIGRATED_PREF, [...done, project]);
  };
  try {
    const plan = migrationPlan(legacy, readNodePresets(view));
    if (plan.length > 0) {
      await sync.submit({ commands: plan.map((p) => saveNodePresetCommand(p)), label: IMPORT_LABEL });
      services.toasts.push({
        severity: 'info',
        message: `Imported ${String(plan.length)} node preset${plan.length === 1 ? '' : 's'} into this project.`,
        key: 'graph:preset-import',
      });
    }
    mark();
    return plan.length;
  } catch {
    // Refused (permissions changed, project switched): retried on the next opportunity.
    return null;
  } finally {
    if (running.get(services) === project) running.delete(services);
  }
}
