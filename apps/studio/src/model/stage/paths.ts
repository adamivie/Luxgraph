/**
 * Stage document paths and edit classification.
 *
 * `classifyStagePath` mirrors `lux-commands::schema::classify` for stage `Set`
 * paths (the implemented rules; M1e-interfaces §4 lists a longer geometry
 * field list than the classifier implements, and the classifier wins because
 * it decides what the engine recompiles): geometry-only edits are predicted locally by the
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
export function classifyStagePath(path: DocPath): StageEditClass {
  const segs = path
    .split('/')
    .slice(1)
    .map((t) => t.replace(/~1/g, '/').replace(/~0/g, '~'));
  if (segs[0] !== 'stage') return 'none';
  const [, section, id, first, second] = segs;
  switch (section ?? '') {
    case 'settings':
    case 'emitter_order':
      return 'topology';
    case 'canvas_order':
      return 'canvases';
    case 'props':
      if (id === undefined || first === undefined) return 'topology';
      switch (first) {
        case 'transform':
        case 'lights_per_node':
        case 'parent':
          return 'geometry';
        case 'model':
          return second !== undefined && GEOMETRY_MODEL_FIELDS.has(second) ? 'geometry' : 'topology';
        case 'name':
        case 'tags':
          return 'membership';
        case 'notes':
          return 'none';
        default:
          return 'topology';
      }
    case 'selections':
    case 'groups':
    case 'subprops':
      return first === 'name' ? 'none' : 'membership';
    case 'assemblies':
      // Every other assembly field re-places the props under it (geometry dirt; no new pixels).
      return first === 'name' || first === 'locked' ? 'none' : 'geometry';
    case 'canvases':
      return first === 'name' ? 'none' : 'canvases';
    case 'scenery':
    case 'views':
      return 'none';
    default:
      return 'none';
  }
}

/** Model fields whose `Set` keeps the topology (`schema::classify`, prop arm). */
const GEOMETRY_MODEL_FIELDS: ReadonlySet<string> = new Set(['length_m', 'spacing', 'size_m', 'pitch_m']);
