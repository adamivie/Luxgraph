/**
 * Project node presets (02 §16.1 `NodePreset`, M1c-C1 X4, feature
 * `node_presets.v1`): the document home of the node preset library,
 * `/project/node_presets/{id}` in `project.json`, written only with the
 * `save_node_preset` / `delete_node_preset` project commands (exact inverses,
 * one undo entry each). Mirror of `lux_model::doc::preset::NodePreset`.
 *
 * Readers narrow the untrusted mirror (a malformed entry is skipped, never
 * fatal); builders produce the wire commands.
 *
 * Owner: nodeeditor agent (docs/dev/M1c-C1.md §X4).
 */

import { type Command } from '@/net';

import { type EntityId, type Json } from '../json';

export interface NodePresetDoc {
  readonly id: EntityId;
  /** Node type id (`gen.plasma`, `user.shader:<sha256>`). */
  readonly ty: string;
  readonly name: string;
  readonly tags: readonly string[];
  /** Values by param key; `null` resets the param to its default when applied. */
  readonly values: Readonly<Record<string, Json | null>>;
}

type Rec = Readonly<Record<string, unknown>>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function isJson(v: unknown): v is Json {
  if (v === null || typeof v === 'boolean' || typeof v === 'string') return true;
  if (typeof v === 'number') return Number.isFinite(v);
  if (Array.isArray(v)) return v.every(isJson);
  if (isRec(v)) return Object.values(v).every(isJson);
  return false;
}

function readPreset(key: string, raw: unknown): NodePresetDoc | null {
  if (!isRec(raw)) return null;
  const { id, ty, name, tags, values } = raw;
  if (id !== key || typeof ty !== 'string' || typeof name !== 'string') return null;
  const tagList = Array.isArray(tags) ? tags.filter((t): t is string => typeof t === 'string') : [];
  const out: Record<string, Json | null> = {};
  if (isRec(values)) {
    for (const [k, v] of Object.entries(values)) {
      if (!isJson(v)) return null;
      out[k] = v;
    }
  } else if (values !== undefined) {
    return null;
  }
  return { id: key, ty, name, tags: tagList, values: out };
}

/**
 * The presets of `/project/node_presets` in library order, optionally only
 * those of node type `ty`. `view` is the document mirror root.
 */
export function readNodePresets(view: unknown, ty?: string): readonly NodePresetDoc[] {
  if (!isRec(view)) return [];
  const project = view['project'];
  if (!isRec(project)) return [];
  const lib = project['node_presets'];
  if (!isRec(lib)) return [];
  return Object.entries(lib).flatMap(([key, raw]) => {
    const p = readPreset(key, raw);
    return p !== null && (ty === undefined || p.ty === ty) ? [p] : [];
  });
}

/** `save_node_preset`: add (or replace, by id) a preset; `index` positions it in the library. */
export function saveNodePresetCommand(preset: NodePresetDoc, index?: number): Command {
  const json: Record<string, Json> = {
    id: preset.id,
    ty: preset.ty,
    name: preset.name,
    values: { ...preset.values },
  };
  if (preset.tags.length > 0) json['tags'] = [...preset.tags];
  return {
    kind: 'project',
    args:
      index === undefined ? { op: 'save_node_preset', preset: json } : { op: 'save_node_preset', preset: json, index },
  };
}

/** `delete_node_preset`. */
export function deleteNodePresetCommand(id: EntityId): Command {
  return { kind: 'project', args: { op: 'delete_node_preset', preset: id } };
}
