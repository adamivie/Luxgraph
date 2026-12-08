/**
 * Stage support for the MockEngine (owner: stage agent): expands the typed
 * `StageCommand`s (`{kind: "stage"}`) into document sets/removes the way the
 * engine's handlers change the Document, and builds an LXPG pixel geometry
 * from the props (positions from the model's node count laid out along the
 * model's extent; enough for the editor, picking and the e2e scenarios).
 */

import { type Json } from '../../src/model/json';
import { type PropModel } from '../../src/model/stage/doc';
import { encodeLxbm } from '../../src/model/stage/lxbm';
import { defaultModel, modelExtent, modelNodeCount } from '../../src/model/stage/models';
import { readStage } from '../../src/model/stage/read';
import { newUlid, ULID_RE } from '../../src/model/ulid';
import { encodeLxpg } from '../../src/viewport/lxpg';

/** One document change: `value === undefined` removes the path. */
export interface StageSet {
  readonly path: string;
  readonly value: Json | undefined;
}

type Rec = Record<string, unknown>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function esc(id: string): string {
  return id.replace(/~/g, '~0').replace(/\//g, '~1');
}

function stageOf(doc: unknown): Rec {
  const s = isRec(doc) ? doc['stage'] : undefined;
  return isRec(s) ? s : {};
}

function table(doc: unknown, key: string): Rec {
  const t = stageOf(doc)[key];
  return isRec(t) ? t : {};
}

/**
 * A client-supplied entity id: like the engine (`lux_core::id::Id<T>`), only canonical
 * ULIDs are accepted; anything else is refused with the engine's validation message.
 */
function clientId(v: unknown, at: string): string {
  if (v === undefined || v === null) return newUlid();
  if (typeof v !== 'string' || !ULID_RE.test(v)) {
    throw new Error(`type mismatch at ${at}/id: invalid ULID ${JSON.stringify(v)}`);
  }
  return v;
}

const IDENTITY = { translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] };

/** A prop with the serde defaults filled in. */
export function fullProp(p: Rec, id: string): Json {
  return {
    id,
    name: typeof p['name'] === 'string' ? p['name'] : 'Prop',
    model: (p['model'] ?? defaultModel('Line')) as Json,
    transform: (p['transform'] ?? IDENTITY) as Json,
    parent: (p['parent'] ?? null) as Json,
    color_model: (p['color_model'] ?? 'Rgb') as Json,
    lights_per_node: (p['lights_per_node'] ?? 1) as Json,
    reverse: (p['reverse'] ?? false) as Json,
    hidden_nodes: (p['hidden_nodes'] ?? []) as Json,
    tags: (p['tags'] ?? []) as Json,
    enabled: (p['enabled'] ?? true) as Json,
    notes: (p['notes'] ?? '') as Json,
    locked: (p['locked'] ?? false) as Json,
    buffer_style: (p['buffer_style'] ?? null) as Json,
  };
}

/**
 * Like the engine (`ValidationReason::DuplicateName`, 03 §6): props, groups, canvases and saved
 * selections need a name no other entity of the same kind uses, compared case-insensitively.
 */
const UNIQUE_NAMES: ReadonlySet<string> = new Set(['props', 'groups', 'canvases', 'selections']);

function checkName(doc: unknown, key: string, id: string, name: unknown): void {
  if (!UNIQUE_NAMES.has(key) || typeof name !== 'string') return;
  const lower = name.toLowerCase();
  for (const [other, e] of Object.entries(table(doc, key))) {
    if (other !== id && isRec(e) && typeof e['name'] === 'string' && e['name'].toLowerCase() === lower) {
      throw new Error(`name at /stage/${key}/${id}/name is already used by ${other}`);
    }
  }
}

function entity(doc: unknown, key: string, v: unknown, defaults: Rec): StageSet[] {
  const e = isRec(v) ? v : {};
  const id = clientId(e['id'], `/stage/${key}`);
  checkName(doc, key, id, e['name']);
  return [{ path: `/stage/${key}/${esc(id)}`, value: { ...defaults, ...e, id } }];
}

function order(doc: unknown): Json[] {
  const o = stageOf(doc)['emitter_order'];
  if (Array.isArray(o) && o.length > 0) return o as Json[];
  return Object.keys(table(doc, 'props')).map((id) => ({ Prop: id }));
}

/** Expands one stage command; throws a message string for unsupported/invalid commands. */
export function expandStageCommand(doc: unknown, cmd: unknown): StageSet[] {
  if (!isRec(cmd) || typeof cmd['op'] !== 'string') throw new Error('malformed stage command');
  const props = table(doc, 'props');
  switch (cmd['op']) {
    case 'add_prop': {
      const p = isRec(cmd['prop']) ? cmd['prop'] : {};
      const id = clientId(p['id'], '/stage/props');
      checkName(doc, 'props', id, p['name'] ?? 'Prop');
      return [
        { path: `/stage/props/${esc(id)}`, value: fullProp(p, id) },
        { path: '/stage/emitter_order', value: [...order(doc), { Prop: id }] },
      ];
    }
    case 'remove_prop': {
      const id = String(cmd['prop']);
      if (!(id in props)) throw new Error(`no prop ${id}`);
      return [
        { path: `/stage/props/${esc(id)}`, value: undefined },
        { path: '/stage/emitter_order', value: order(doc).filter((e) => !(isRec(e) && e['Prop'] === id)) },
      ];
    }
    case 'set_model':
      return [{ path: `/stage/props/${esc(String(cmd['prop']))}/model`, value: cmd['model'] as Json }];
    case 'set_transform': {
      const ids = Array.isArray(cmd['props']) ? cmd['props'] : [];
      const ts = Array.isArray(cmd['transforms']) ? cmd['transforms'] : [];
      return ids.map((id, i) => {
        const p = props[String(id)];
        if (isRec(p) && p['locked'] === true) throw new Error(`prop ${String(id)} is locked`);
        return { path: `/stage/props/${esc(String(id))}/transform`, value: ts[i] as Json };
      });
    }
    case 'set_hidden_nodes':
      return [{ path: `/stage/props/${esc(String(cmd['prop']))}/hidden_nodes`, value: cmd['hidden'] as Json }];
    case 'set_tags': {
      const t = isRec(cmd['target']) ? cmd['target'] : {};
      const key = t['kind'] === 'group' ? 'groups' : t['kind'] === 'controller' ? 'controllers' : 'props';
      return [{ path: `/stage/${key}/${esc(String(t['id']))}/tags`, value: cmd['tags'] as Json }];
    }
    case 'reorder_emitters':
      return [{ path: '/stage/emitter_order', value: cmd['order'] as Json }];
    case 'duplicate_emitters': {
      const ids = Array.isArray(cmd['props']) ? cmd['props'].map(String) : [];
      const newIds = Array.isArray(cmd['ids']) ? cmd['ids'].map(String) : [];
      const off = Array.isArray(cmd['offset']) ? (cmd['offset'] as number[]) : [0, 0, 0];
      const out: StageSet[] = [];
      const ord = order(doc);
      ids.forEach((id, i) => {
        const p = props[id];
        if (!isRec(p)) return;
        const nid = clientId(newIds[i], '/stage/props');
        const t = isRec(p['transform']) ? p['transform'] : IDENTITY;
        const tr = Array.isArray(t.translation) ? (t.translation as number[]) : [0, 0, 0];
        const moved = { ...t, translation: tr.map((v, k) => v + (off[k] ?? 0)) };
        out.push({
          path: `/stage/props/${esc(nid)}`,
          value: { ...(fullProp(p, nid) as Rec), name: `${String(p['name'])} copy`, transform: moved },
        });
        ord.push({ Prop: nid });
      });
      out.push({ path: '/stage/emitter_order', value: ord });
      return out;
    }
    case 'add_assembly':
      return entity(doc, 'assemblies', cmd['assembly'], { parent: null, transform: IDENTITY, locked: false });
    case 'remove_assembly':
      return [{ path: `/stage/assemblies/${esc(String(cmd['assembly']))}`, value: undefined }];
    case 'set_parent': {
      const t = isRec(cmd['target']) ? cmd['target'] : {};
      const key = t['kind'] === 'assembly' ? 'assemblies' : t['kind'] === 'scenery' ? 'scenery' : 'props';
      return [{ path: `/stage/${key}/${esc(String(t['id']))}/parent`, value: (cmd['parent'] ?? null) as Json }];
    }
    case 'add_group':
      return entity(doc, 'groups', cmd['group'], { members: [], buffer: { kind: 'default' }, tags: [] });
    case 'remove_group':
      return [{ path: `/stage/groups/${esc(String(cmd['group']))}`, value: undefined }];
    case 'set_group_members':
      return [{ path: `/stage/groups/${esc(String(cmd['group']))}/members`, value: cmd['members'] as Json }];
    case 'add_sub_prop':
      return entity(doc, 'subprops', cmd['subprop'], { buffer: { kind: 'parent_crop' } });
    case 'remove_sub_prop':
      return [{ path: `/stage/subprops/${esc(String(cmd['subprop']))}`, value: undefined }];
    case 'save_selection':
      return entity(doc, 'selections', cmd['selection'], {});
    case 'remove_selection':
      return [{ path: `/stage/selections/${esc(String(cmd['selection']))}`, value: undefined }];
    case 'add_canvas': {
      const sets = entity(doc, 'canvases', cmd['canvas'], {
        projection: { kind: 'planar', basis: { origin: [0, 0, 0], u: [1, 0, 0], v: [0, 1, 0] } },
        bounds: { kind: 'fit', margin: 0 },
        resolution: { kind: 'auto', max: 512 },
        aspect: 'fit',
        filter: null,
        footprint: { kind: 'knn' },
        edge: 'clamp',
      });
      const id = (sets[0]?.value as Rec | undefined)?.['id'];
      const ord = stageOf(doc)['canvas_order'];
      return [
        ...sets,
        { path: '/stage/canvas_order', value: [...(Array.isArray(ord) ? (ord as Json[]) : []), String(id)] },
      ];
    }
    case 'remove_canvas':
      return [{ path: `/stage/canvases/${esc(String(cmd['canvas']))}`, value: undefined }];
    case 'fit_canvas_to_members': {
      const id = String(cmd['canvas']);
      const xs: number[] = [];
      const ys: number[] = [];
      for (const p of Object.values(props))
        if (isRec(p) && isRec(p['transform']) && Array.isArray(p['transform']['translation'])) {
          const tr = p['transform']['translation'] as number[];
          xs.push(tr[0] ?? 0);
          ys.push(tr[1] ?? 0);
        }
      const min = [Math.min(0, ...xs), Math.min(0, ...ys)];
      const max = [Math.max(1, ...xs), Math.max(1, ...ys)];
      return [{ path: `/stage/canvases/${esc(id)}/bounds`, value: { kind: 'fixed', min, max } }];
    }
    case 'add_scenery':
      return entity(doc, 'scenery', cmd['scenery'], { transform: IDENTITY, parent: null, opacity: 1, locked: false });
    case 'remove_scenery':
      return [{ path: `/stage/scenery/${esc(String(cmd['scenery']))}`, value: undefined }];
    case 'add_view':
      return entity(doc, 'views', cmd['view'], { hidden: [] });
    case 'remove_view':
      return [{ path: `/stage/views/${esc(String(cmd['view']))}`, value: undefined }];
    case 'import': {
      if (cmd['format'] !== 'points')
        throw new Error(
          'xLights imports are not supported by this build (03 §14: importer pending); use a points CSV/JSON import',
        );
      const rows = String(cmd['data'])
        .trim()
        .split(/\r?\n/)
        .slice(1)
        .map((l) => l.split(',').map(Number));
      const id = newUlid();
      const model = {
        type: 'PointCloud',
        points: { Inline: rows.map((r) => [r[0] ?? 0, r[1] ?? 0, r[2] ?? 0]) },
        normals: null,
        strands: null,
        strings: [rows.length],
        native: 'Index',
        provenance: 'Csv',
      };
      return [
        { path: `/stage/props/${esc(id)}`, value: fullProp({ name: 'Imported points', model }, id) },
        { path: '/stage/emitter_order', value: [...order(doc), { Prop: id }] },
      ];
    }
    default:
      throw new Error(`stage command ${cmd['op']} is not supported by the mock engine`);
  }
}

/** True when a stage path changes pixel positions or the pixel table. */
export function touchesLayout(path: string): boolean {
  return /^\/stage\/(props|emitter_order|assemblies)/.test(path);
}

/** LXPG geometry (`pos`, `emitter`, `flags`) of the document's enabled props in emitter order. */
export function stageGeometry(doc: unknown, topo: bigint, geom: bigint): ArrayBuffer {
  const { doc: stage } = readStage(stageOf(doc));
  const ids = (
    stage.emitter_order.length > 0 ? stage.emitter_order : Object.keys(stage.props).map((id) => ({ Prop: id }))
  )
    .flatMap((e) => ('Prop' in e ? [e.Prop] : []))
    .filter((id) => stage.props[id]?.enabled === true);
  const pos: number[] = [];
  const emitters: { first: number; len: number; bulbM: number; colorRgb: number; kind: number }[] = [];
  const emitterOf: number[] = [];
  ids.forEach((id, ei) => {
    const p = stage.props[id];
    if (p === undefined) return;
    const first = pos.length / 3;
    const pts = modelPoints(p.model);
    const [tx, ty, tz] = p.transform.translation;
    const [sx, sy, sz] = p.transform.scale;
    for (const q of pts) {
      pos.push(tx + q[0] * sx, ty + q[1] * sy, tz + q[2] * sz);
      emitterOf.push(ei);
    }
    emitters.push({ first, len: pts.length, bulbM: 0.02, colorRgb: 0xffffff, kind: 0 });
  });
  const len = pos.length / 3;
  return encodeLxpg({
    topo,
    geom,
    pos: Float32Array.from(pos),
    emitter: Uint32Array.from(emitterOf),
    flags: new Uint8Array(len),
    emitters,
  });
}

/** Node positions (prop-local, metres) laid out over the model's extent. */
export function modelPoints(m: PropModel): [number, number, number][] {
  if (m.type === 'PointCloud' && 'Inline' in m.points)
    return m.points.Inline.flatMap((r): [number, number, number][] => (r === null ? [] : [[r[0], r[1], r[2]]]));
  const n = Math.max(1, Math.min(200_000, modelNodeCount(m) ?? 1));
  const [w, h] = modelExtent(m);
  if (m.type === 'Matrix') {
    const cols = Math.max(1, m.layout.strings);
    const rows = Math.max(1, Math.ceil(n / cols));
    const out: [number, number, number][] = [];
    for (let c = 0; c < cols; c += 1)
      for (let r = 0; r < rows && out.length < n; r += 1) {
        const rr = m.zigzag && c % 2 === 1 ? rows - 1 - r : r;
        out.push([(cols === 1 ? 0 : c / (cols - 1) - 0.5) * w, (rows === 1 ? 0 : rr / (rows - 1) - 0.5) * h, 0]);
      }
    return out;
  }
  const out: [number, number, number][] = [];
  for (let i = 0; i < n; i += 1) {
    const t = n === 1 ? 0.5 : i / (n - 1);
    out.push([(t - 0.5) * Math.max(w, 0.01), h > 0 && w === 0 ? (t - 0.5) * h : 0, 0]);
  }
  return out;
}

const csvField = (s: string): string => (/[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s);

/**
 * `stage.export_points` CSV (03 §20 `csv_points`): one row per pixel of the
 * enabled props in emitter order. The mock has no patch addresses here, so
 * strand / controller / port / universe / channel are empty.
 */
export function stagePointsCsv(doc: unknown): string {
  const { doc: stage } = readStage(stageOf(doc));
  const ids = (
    stage.emitter_order.length > 0 ? stage.emitter_order : Object.keys(stage.props).map((id) => ({ Prop: id }))
  )
    .flatMap((e) => ('Prop' in e ? [e.Prop] : []))
    .filter((id) => stage.props[id]?.enabled === true);
  const rows = ['name,node,x,y,z,strand,controller,port,universe,channel'];
  for (const id of ids) {
    const p = stage.props[id];
    if (p === undefined) continue;
    const [tx, ty, tz] = p.transform.translation;
    const [sx, sy, sz] = p.transform.scale;
    modelPoints(p.model).forEach((q, i) => {
      const xyz = [tx + q[0] * sx, ty + q[1] * sy, tz + q[2] * sz].map((v) => v.toFixed(4));
      rows.push([csvField(p.name), String(i + 1), ...xyz, '', '', '', '', ''].join(','));
    });
  }
  return `${rows.join('\n')}\n`;
}

/**
 * `stage.buffer_map` (B5) emulation: a prop's native buffer (a matrix is
 * strings × nodes per string in wire order, everything else one row), a
 * subprop as its prop's, a group as its member props side by side. Pixel
 * indices follow the emitter order like the geometry.
 */
export function stageBufferMap(doc: unknown, target: unknown): Json {
  const { doc: stage } = readStage(stageOf(doc));
  const ids = (
    stage.emitter_order.length > 0 ? stage.emitter_order : Object.keys(stage.props).map((id) => ({ Prop: id }))
  )
    .flatMap((e) => ('Prop' in e ? [e.Prop] : []))
    .filter((id) => stage.props[id]?.enabled === true);
  const firstOf = new Map<string, number>();
  let at = 0;
  for (const id of ids) {
    const p = stage.props[id];
    if (p === undefined) continue;
    firstOf.set(id, at);
    at += modelPoints(p.model).length;
  }
  const t = typeof target === 'object' && target !== null ? (target as Record<string, unknown>) : {};
  const propIds: string[] = [];
  if (typeof t['prop'] === 'string') propIds.push(t['prop']);
  else if (typeof t['subprop'] === 'string') {
    const s = stage.subprops[t['subprop']];
    if (s !== undefined) propIds.push(s.prop);
  } else if (typeof t['group'] === 'string') {
    for (const m of stage.groups[t['group']]?.members ?? []) {
      if (m.kind === 'emitter' && 'Prop' in m.id) propIds.push(m.id.Prop);
      else if (m.kind === 'sub_prop') propIds.push(m.prop);
    }
  }
  const cells: [number, number, number][] = [];
  let w = 0;
  let h = 0;
  for (const id of propIds) {
    const p = stage.props[id];
    const first = firstOf.get(id);
    if (p === undefined || first === undefined) throw new Error(`unknown buffer target ${id}`);
    const n = modelPoints(p.model).length;
    const cols = p.model.type === 'Matrix' ? Math.max(1, p.model.layout.strings) : n;
    const rows = Math.max(1, Math.ceil(n / cols));
    for (let i = 0; i < n; i += 1)
      cells.push([
        first + i,
        w + (p.model.type === 'Matrix' ? Math.floor(i / rows) : i),
        p.model.type === 'Matrix' ? i % rows : 0,
      ]);
    w += cols;
    h = Math.max(h, rows);
  }
  if (propIds.length === 0) throw new Error('no buffer target');
  const bytes = new Uint8Array(encodeLxbm(w, h, cells));
  let bin = '';
  for (const b of bytes) bin += String.fromCharCode(b);
  return { encoding: 'base64', data: btoa(bin) };
}
