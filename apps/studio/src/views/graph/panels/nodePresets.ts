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

/** The library over a prefs store (`get`/`set` of `graph.nodePresets`). */
export function createNodePresetLibrary(_prefs: Prefs): NodePresetLibrary {
  throw new Error('owner: panels agent');
}
