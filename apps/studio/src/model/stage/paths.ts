/**
 * Stage document paths and edit classification.
 *
 * `classifyStagePath` mirrors `lux-commands::schema::classify` for stage `Set`
 * paths (M1e-interfaces §4): geometry-only edits are predicted locally by the
 * viewport (07 §9.4, per-emitter transform) and never shimmer; topology edits
 * show the "recompiling" shimmer until the next `stage.layout`. The lists are
 * pinned by a table test against the Rust classifier fixture
 * (`tests/fixtures/stage-doc/classify.json`, written by the backend agent).
 *
 * Owner: stage agent.
 */

import { type DocPath } from '@/net';

import { type EntityId } from '../json';

export type StageEditClass = 'geometry' | 'topology' | 'membership' | 'canvases' | 'none';

export const stagePaths = {
  prop: (id: EntityId): DocPath => `/stage/props/${id}`,
  propModel: (id: EntityId, field?: string): DocPath =>
    `/stage/props/${id}/model${field === undefined ? '' : `/${field}`}`,
  propTransform: (id: EntityId): DocPath => `/stage/props/${id}/transform`,
  propField: (id: EntityId, field: string): DocPath => `/stage/props/${id}/${field}`,
  assembly: (id: EntityId): DocPath => `/stage/assemblies/${id}`,
  group: (id: EntityId): DocPath => `/stage/groups/${id}`,
  subprop: (id: EntityId): DocPath => `/stage/subprops/${id}`,
  canvas: (id: EntityId, field?: string): DocPath => `/stage/canvases/${id}${field === undefined ? '' : `/${field}`}`,
  scenery: (id: EntityId): DocPath => `/stage/scenery/${id}`,
  view: (id: EntityId): DocPath => `/stage/views/${id}`,
  settings: (field: string): DocPath => `/stage/settings/${field}`,
} as const;

/** How the engine will treat a `Set` at `path` (geometry fast path vs topology recompile). */
export function classifyStagePath(_path: DocPath): StageEditClass {
  throw new Error('owner: stage agent');
}
