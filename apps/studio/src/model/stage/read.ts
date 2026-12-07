/**
 * Read model of the stage for the editors: validates the untrusted mirror JSON
 * (`/stage`) into `StageDoc` (serde defaults applied, invalid entries dropped
 * and reported) and derives the views the editors render: the props tree by
 * assembly, the emitter order with unlisted props appended by id (03 K3),
 * per-prop model summaries, tags, groups, canvases and bookmarks.
 *
 * Memoised per mirror object identity: immer structural sharing keeps
 * unchanged subtrees identical, so a patch to one prop re-derives one entry.
 *
 * Owner: stage agent.
 */

import { type EntityId, type Json, type Quat, type Vec2, type Vec3 } from '../json';
import {
  type Assembly,
  type BufferStyle,
  type CameraSpec,
  type Canvas,
  type CanvasBounds,
  type CanvasProjection,
  type CanvasResolution,
  type ColorModel,
  type Controller,
  type EmitterId,
  type FootprintMode,
  type Group,
  type GroupBufferStyle,
  type GroupMember,
  type NamedSelection,
  type NodeRange,
  type NodeRangeSet,
  type Port,
  type PortRun,
  PROP_MODEL_TYPES,
  type ProjFilter,
  type Prop,
  type PropModel,
  type PropModelType,
  type Scenery,
  type SceneryKindSpec,
  type StageDoc,
  type StageSettings,
  type StartAddress,
  type SubProp,
  type SubPropBuffer,
  type SubPropNodes,
  type Transform3,
  type View,
  type ViewBasis,
} from './doc';
import { defaultModel, modelNodeCount, modelStrings } from './models';

export interface ReadIssue {
  /** JSON Pointer of the offending value. */
  readonly path: string;
  readonly message: string;
}

export interface StageRead {
  readonly doc: StageDoc;
  /** Entries dropped or defaulted while reading (shown in the diagnostics panel in dev builds). */
  readonly issues: readonly ReadIssue[];
}

/** One row of the props list (07 §9.7): a prop or an assembly, nested by `parent`. */
export type PropsTreeNode =
  | {
      readonly kind: 'assembly';
      readonly assembly: Assembly;
      readonly children: readonly PropsTreeNode[];
    }
  | {
      readonly kind: 'prop';
      readonly prop: Prop;
      /** Position in the effective emitter order (PixelTable order). */
      readonly order: number;
      readonly model: PropModelType;
      /** Model nodes incl. hidden (from the model parameters; the engine's count wins once compiled). */
      readonly nodes: number;
    };

export interface PropSummary {
  readonly id: EntityId;
  readonly name: string;
  readonly model: PropModelType;
  readonly nodes: number;
  readonly strings: number;
  readonly locked: boolean;
  readonly enabled: boolean;
  readonly tags: readonly string[];
}

// ------------------------------------------------------------------ primitive readers

type Rec = Readonly<Record<string, unknown>>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** Collects issues while reading. */
class Ctx {
  readonly issues: ReadIssue[] = [];
  report(path: string, message: string): void {
    this.issues.push({ path, message });
  }
}

const IDENTITY: Transform3 = { translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] };

function esc(key: string): string {
  return key.replace(/~/g, '~0').replace(/\//g, '~1');
}

function finite(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

function num(cx: Ctx, o: Rec, key: string, def: number, path: string): number {
  const v = o[key];
  if (v === undefined) return def;
  if (finite(v)) return v;
  cx.report(`${path}/${esc(key)}`, 'expected a number');
  return def;
}

function uint(cx: Ctx, o: Rec, key: string, def: number, path: string): number {
  const v = o[key];
  if (v === undefined) return def;
  if (finite(v) && Number.isInteger(v) && v >= 0) return v;
  cx.report(`${path}/${esc(key)}`, 'expected a non-negative integer');
  return def;
}

function bool(cx: Ctx, o: Rec, key: string, def: boolean, path: string): boolean {
  const v = o[key];
  if (v === undefined) return def;
  if (typeof v === 'boolean') return v;
  cx.report(`${path}/${esc(key)}`, 'expected a boolean');
  return def;
}

function str(cx: Ctx, o: Rec, key: string, def: string, path: string): string {
  const v = o[key];
  if (v === undefined) return def;
  if (typeof v === 'string') return v;
  cx.report(`${path}/${esc(key)}`, 'expected a string');
  return def;
}

function oneOf<T extends string>(cx: Ctx, o: Rec, key: string, values: readonly T[], def: T, path: string): T {
  const v = o[key];
  if (v === undefined) return def;
  if (typeof v === 'string' && (values as readonly string[]).includes(v)) return v as T;
  cx.report(`${path}/${esc(key)}`, `expected one of ${values.join(', ')}`);
  return def;
}

function asVec(v: unknown, n: 2 | 3 | 4): number[] | null {
  if (!Array.isArray(v) || v.length !== n || !v.every(finite)) return null;
  return v;
}

function vec3(cx: Ctx, o: Rec, key: string, def: Vec3, path: string): Vec3 {
  const v = o[key];
  if (v === undefined) return def;
  const a = asVec(v, 3);
  if (a !== null) return [a[0] ?? 0, a[1] ?? 0, a[2] ?? 0];
  cx.report(`${path}/${esc(key)}`, 'expected [x, y, z]');
  return def;
}

function vec2OrNull(cx: Ctx, o: Rec, key: string, path: string): Vec2 | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  const a = asVec(v, 2);
  if (a !== null) return [a[0] ?? 0, a[1] ?? 0];
  cx.report(`${path}/${esc(key)}`, 'expected [x, y] or null');
  return null;
}

function vec2(cx: Ctx, o: Rec, key: string, def: Vec2, path: string): Vec2 {
  const v = o[key];
  if (v === undefined) return def;
  const a = asVec(v, 2);
  if (a !== null) return [a[0] ?? 0, a[1] ?? 0];
  cx.report(`${path}/${esc(key)}`, 'expected [x, y]');
  return def;
}

function numList(cx: Ctx, o: Rec, key: string, def: readonly number[], path: string, int: boolean): number[] {
  const v = o[key];
  if (v === undefined) return [...def];
  if (Array.isArray(v) && v.every((x) => finite(x) && (!int || (Number.isInteger(x) && x >= 0)))) return v as number[];
  cx.report(`${path}/${esc(key)}`, int ? 'expected a list of non-negative integers' : 'expected a list of numbers');
  return [...def];
}

function numListOrNull(cx: Ctx, o: Rec, key: string, path: string, int: boolean): number[] | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  return numList(cx, o, key, [], path, int);
}

function numOrNull(cx: Ctx, o: Rec, key: string, path: string): number | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  if (finite(v)) return v;
  cx.report(`${path}/${esc(key)}`, 'expected a number or null');
  return null;
}

function id(v: unknown): v is EntityId {
  return typeof v === 'string' && v !== '';
}

function idOrNull(cx: Ctx, o: Rec, key: string, path: string): EntityId | null {
  const v = o[key];
  if (v === undefined || v === null) return null;
  if (id(v)) return v;
  cx.report(`${path}/${esc(key)}`, 'expected an id or null');
  return null;
}

function strList(cx: Ctx, o: Rec, key: string, path: string): string[] {
  const v = o[key];
  if (v === undefined) return [];
  if (Array.isArray(v) && v.every((x) => typeof x === 'string')) return v;
  cx.report(`${path}/${esc(key)}`, 'expected a list of strings');
  return [];
}

/** Externally tagged enum value `{Tag: body}` → `[tag, body]`. */
function tagged(v: unknown): readonly [string, unknown] | null {
  if (!isRec(v)) return null;
  const keys = Object.keys(v);
  if (keys.length !== 1) return null;
  const k = keys[0];
  return k === undefined ? null : [k, v[k]];
}

function rec(v: unknown): Rec {
  return isRec(v) ? v : {};
}

// ------------------------------------------------------------------ shared structures

function transform(cx: Ctx, v: unknown, path: string): Transform3 {
  if (v === undefined) return IDENTITY;
  if (!isRec(v)) {
    cx.report(path, 'expected a transform');
    return IDENTITY;
  }
  const r = v['rotation'];
  let rotation: Quat = IDENTITY.rotation;
  if (r !== undefined) {
    const q = asVec(r, 4);
    if (q === null) cx.report(`${path}/rotation`, 'expected a quaternion [x, y, z, w]');
    else rotation = [q[0] ?? 0, q[1] ?? 0, q[2] ?? 0, q[3] ?? 1];
  }
  return {
    translation: vec3(cx, v, 'translation', IDENTITY.translation, path),
    rotation,
    scale: vec3(cx, v, 'scale', IDENTITY.scale, path),
  };
}

export function readEmitterId(v: unknown): EmitterId | null {
  const t = tagged(v);
  if (t === null || !id(t[1])) return null;
  if (t[0] === 'Prop') return { Prop: t[1] };
  if (t[0] === 'Fixture') return { Fixture: t[1] };
  return null;
}

function nodeRanges(cx: Ctx, v: unknown, path: string): NodeRangeSet {
  if (v === undefined) return [];
  if (!Array.isArray(v)) {
    cx.report(path, 'expected a list of node ranges');
    return [];
  }
  const out: NodeRange[] = [];
  v.forEach((r: unknown, i) => {
    if (isRec(r) && finite(r['start']) && finite(r['end']) && r['start'] >= 0 && r['end'] >= r['start'])
      out.push({ start: r['start'], end: r['end'] });
    else cx.report(`${path}/${String(i)}`, 'expected {start, end}');
  });
  return out;
}

const BUFFER_BASES = ['native', 'front', 'top', 'side', 'single'] as const;
const BUFFER_TRANSFORMS = ['none', 'rotate90', 'rotate180', 'rotate270', 'flip_h', 'flip_v'] as const;

function bufferStyle(cx: Ctx, v: unknown, path: string): BufferStyle {
  const o = rec(v);
  if (!isRec(v)) cx.report(path, 'expected a buffer style');
  const c = rec(o['cell']);
  const cellKind = c['kind'];
  let cell: BufferStyle['cell'] = { kind: 'auto' };
  if (cellKind === 'metres') cell = { kind: 'metres', m: num(cx, c, 'm', 0.0333, `${path}/cell`) };
  else if (cellKind === 'grid')
    cell = { kind: 'grid', w: uint(cx, c, 'w', 1, `${path}/cell`), h: uint(cx, c, 'h', 1, `${path}/cell`) };
  else if (cellKind !== undefined && cellKind !== 'auto') cx.report(`${path}/cell`, 'unknown cell size kind');
  return {
    base: oneOf(cx, o, 'base', BUFFER_BASES, 'native', path),
    transform: oneOf(cx, o, 'transform', BUFFER_TRANSFORMS, 'none', path),
    cell,
  };
}

function colorModel(cx: Ctx, v: unknown, path: string): ColorModel {
  if (v === undefined || v === 'Rgb') return 'Rgb';
  const t = tagged(v);
  if (t !== null && t[0] === 'Rgbw') {
    const w = rec(rec(t[1])['white']);
    return {
      Rgbw: {
        white: { cct_k: numOrNull(cx, w, 'cct_k', `${path}/Rgbw/white`), xy: vec2OrNull(cx, w, 'xy', path) },
      },
    };
  }
  if (t !== null && t[0] === 'Single') {
    return { Single: { color: vec3(cx, rec(t[1]), 'color', [1, 1, 1], `${path}/Single`) } };
  }
  cx.report(path, 'unknown colour model');
  return 'Rgb';
}

// ------------------------------------------------------------------ models

const CORNERS = ['BottomLeft', 'BottomRight', 'TopLeft', 'TopRight'] as const;
const WINDINGS = ['Cw', 'Ccw'] as const;
const SPACINGS = ['Centers', 'Endpoints'] as const;
const ORIENTATIONS = ['Horizontal', 'Vertical'] as const;
const VSTARTS = ['Bottom', 'Top'] as const;
const AXES = ['X', 'Y', 'Z'] as const;

function layout(
  cx: Ctx,
  v: unknown,
  def: { strings: number; nodes_per_string: number; strands_per_string: number },
  path: string,
) {
  const o = rec(v);
  return {
    strings: uint(cx, o, 'strings', def.strings, path),
    nodes_per_string: uint(cx, o, 'nodes_per_string', def.nodes_per_string, path),
    strands_per_string: uint(cx, o, 'strands_per_string', def.strands_per_string, path),
  };
}

function wiring(cx: Ctx, v: unknown, path: string) {
  const o = rec(v);
  return {
    w: uint(cx, o, 'w', 16, path),
    h: uint(cx, o, 'h', 16, path),
    orientation: oneOf(cx, o, 'orientation', ORIENTATIONS, 'Horizontal', path),
    start: oneOf(cx, o, 'start', CORNERS, 'BottomLeft', path),
    zigzag: bool(cx, o, 'zigzag', true, path),
  };
}

/** Reads a prop model (internally tagged by `type`); `null` for an unknown type. */
export function readModel(cx: Ctx, v: unknown, path: string): PropModel | null {
  if (!isRec(v) || typeof v['type'] !== 'string' || !(PROP_MODEL_TYPES as readonly string[]).includes(v['type'])) {
    cx.report(path, 'unknown or missing model type');
    return null;
  }
  const o = v;
  const type = v['type'] as PropModelType;
  const p = path;
  switch (type) {
    case 'Line':
      return {
        type,
        nodes: uint(cx, o, 'nodes', 50, p),
        strings: uint(cx, o, 'strings', 1, p),
        length_m: num(cx, o, 'length_m', 1, p),
        spacing: oneOf(cx, o, 'spacing', SPACINGS, 'Centers', p),
      };
    case 'Matrix': {
      const m: PropModel = {
        type,
        layout: layout(cx, o['layout'], { strings: 16, nodes_per_string: 50, strands_per_string: 1 }, `${p}/layout`),
        orientation: oneOf(cx, o, 'orientation', ORIENTATIONS, 'Horizontal', p),
        start: oneOf(cx, o, 'start', CORNERS, 'BottomLeft', p),
        zigzag: bool(cx, o, 'zigzag', true, p),
        size_m: vec2OrNull(cx, o, 'size_m', p),
        pitch_m: vec2OrNull(cx, o, 'pitch_m', p),
      };
      if (o['panels'] === undefined || o['panels'] === null) return m;
      const t = rec(o['panels']);
      const pp = `${p}/panels`;
      const rot = numListOrNull(cx, t, 'per_panel_rotation', pp, true);
      return {
        ...m,
        panels: {
          panels_x: uint(cx, t, 'panels_x', 0, pp),
          panels_y: uint(cx, t, 'panels_y', 0, pp),
          panel: wiring(cx, t['panel'], `${pp}/panel`),
          chain: wiring(cx, t['chain'], `${pp}/chain`),
          per_panel_rotation: rot,
        },
      };
    }
    case 'Arches':
      return {
        type,
        arches: uint(cx, o, 'arches', 1, p),
        nodes_per_arch: uint(cx, o, 'nodes_per_arch', 50, p),
        arc_deg: num(cx, o, 'arc_deg', 180, p),
        width_m: num(cx, o, 'width_m', 2, p),
        height_m: num(cx, o, 'height_m', 1, p),
        gap_m: num(cx, o, 'gap_m', 0.2, p),
        spacing: oneOf(cx, o, 'spacing', SPACINGS, 'Centers', p),
        layers: uint(cx, o, 'layers', 1, p),
      };
    case 'Circle':
    case 'Wreath':
      return {
        type,
        rings: numList(cx, o, 'rings', [50], p, true),
        outer_diameter_m: num(cx, o, 'outer_diameter_m', 1, p),
        inner_ratio: num(cx, o, 'inner_ratio', 0.3, p),
        start_angle_deg: num(cx, o, 'start_angle_deg', 90, p),
        winding: oneOf(cx, o, 'winding', WINDINGS, 'Cw', p),
        inside_out: bool(cx, o, 'inside_out', false, p),
        spacing: oneOf(cx, o, 'spacing', SPACINGS, 'Centers', p),
      };
    case 'Tree':
      return {
        type,
        layout: layout(cx, o['layout'], { strings: 16, nodes_per_string: 50, strands_per_string: 1 }, `${p}/layout`),
        kind: oneOf(cx, o, 'kind', ['Round360', 'Flat', 'Ribbon'] as const, 'Round360', p),
        height_m: num(cx, o, 'height_m', 3, p),
        base_diameter_m: num(cx, o, 'base_diameter_m', 2, p),
        top_ratio: num(cx, o, 'top_ratio', 0, p),
        degrees: num(cx, o, 'degrees', 360, p),
        rotation_deg: num(cx, o, 'rotation_deg', 0, p),
        spiral_turns: num(cx, o, 'spiral_turns', 0, p),
        start: oneOf(cx, o, 'start', VSTARTS, 'Bottom', p),
        zigzag: bool(cx, o, 'zigzag', true, p),
        winding: oneOf(cx, o, 'winding', WINDINGS, 'Ccw', p),
      };
    case 'Star':
      return {
        type,
        points: uint(cx, o, 'points', 5, p),
        nodes: uint(cx, o, 'nodes', 100, p),
        layers: numList(cx, o, 'layers', [1], p, false),
        layer_nodes: numListOrNull(cx, o, 'layer_nodes', p, true),
        outer_diameter_m: num(cx, o, 'outer_diameter_m', 1, p),
        inner_ratio: num(cx, o, 'inner_ratio', 0.382, p),
        start_vertex: uint(cx, o, 'start_vertex', 0, p),
        winding: oneOf(cx, o, 'winding', WINDINGS, 'Cw', p),
      };
    case 'Spinner':
      return {
        type,
        layout: layout(cx, o['layout'], { strings: 1, nodes_per_string: 60, strands_per_string: 6 }, `${p}/layout`),
        diameter_m: num(cx, o, 'diameter_m', 1, p),
        hollow: num(cx, o, 'hollow', 0.2, p),
        arc_deg: num(cx, o, 'arc_deg', 360, p),
        start_angle_deg: num(cx, o, 'start_angle_deg', 90, p),
        zigzag: bool(cx, o, 'zigzag', false, p),
        winding: oneOf(cx, o, 'winding', WINDINGS, 'Cw', p),
      };
    case 'Icicles':
      return {
        type,
        strings: uint(cx, o, 'strings', 1, p),
        nodes_per_string: uint(cx, o, 'nodes_per_string', 100, p),
        drop_pattern: numList(cx, o, 'drop_pattern', [3, 4, 5, 4], p, true),
        width_m: num(cx, o, 'width_m', 3, p),
        max_drop_m: num(cx, o, 'max_drop_m', 0.4, p),
        drop_path: oneOf(cx, o, 'drop_path', ['DownOnly', 'DownUp'] as const, 'DownOnly', p),
        drop_spacing_m: numOrNull(cx, o, 'drop_spacing_m', p),
      };
    case 'WindowFrame':
      return {
        type,
        top: uint(cx, o, 'top', 30, p),
        sides: uint(cx, o, 'sides', 40, p),
        bottom: uint(cx, o, 'bottom', 30, p),
        width_m: num(cx, o, 'width_m', 1, p),
        height_m: num(cx, o, 'height_m', 1.3, p),
        start: oneOf(cx, o, 'start', CORNERS, 'BottomLeft', p),
        winding: oneOf(cx, o, 'winding', WINDINGS, 'Cw', p),
      };
    case 'CandyCane':
      return {
        type,
        canes: uint(cx, o, 'canes', 1, p),
        nodes_per_cane: uint(cx, o, 'nodes_per_cane', 50, p),
        height_m: num(cx, o, 'height_m', 1, p),
        hook_ratio: num(cx, o, 'hook_ratio', 0.4, p),
        reverse_hook: bool(cx, o, 'reverse_hook', false, p),
        gap_m: num(cx, o, 'gap_m', 0.2, p),
      };
    case 'Polyline': {
      const verts = Array.isArray(o['vertices']) ? o['vertices'] : [];
      if (o['vertices'] !== undefined && !Array.isArray(o['vertices'])) cx.report(`${p}/vertices`, 'expected a list');
      const vertices = verts.map((vv: unknown, i) => {
        const r = rec(vv);
        const vp = `${p}/vertices/${String(i)}`;
        const hin = r['handle_in'];
        const hout = r['handle_out'];
        return {
          p: vec3(cx, r, 'p', [0, 0, 0], vp),
          handle_in: hin === undefined || hin === null ? null : vec3(cx, r, 'handle_in', [0, 0, 0], vp),
          handle_out: hout === undefined || hout === null ? null : vec3(cx, r, 'handle_out', [0, 0, 0], vp),
          break_after: bool(cx, r, 'break_after', false, vp),
        };
      });
      const na = tagged(o['node_assignment']);
      let node_assignment: Extract<PropModel, { type: 'Polyline' }>['node_assignment'] = { Total: { nodes: 50 } };
      if (na !== null && na[0] === 'Total')
        node_assignment = { Total: { nodes: uint(cx, rec(na[1]), 'nodes', 50, `${p}/node_assignment/Total`) } };
      else if (na !== null && na[0] === 'PerSegment')
        node_assignment = {
          PerSegment: { nodes: numList(cx, rec(na[1]), 'nodes', [], `${p}/node_assignment/PerSegment`, true) },
        };
      else if (na !== null && na[0] === 'Pitch')
        node_assignment = { Pitch: { pitch_m: num(cx, rec(na[1]), 'pitch_m', 0.0333, `${p}/node_assignment/Pitch`) } };
      else if (o['node_assignment'] !== undefined) cx.report(`${p}/node_assignment`, 'unknown node assignment');
      return {
        type,
        vertices,
        node_assignment,
        corner_nodes: oneOf(cx, o, 'corner_nodes', ['Shared', 'None', 'Both'] as const, 'None', p),
        strings: numList(cx, o, 'strings', [], p, true),
      };
    }
    case 'CustomGrid': {
      const t = tagged(o['cells']);
      let cells: Extract<PropModel, { type: 'CustomGrid' }>['cells'] = { Sparse: [] };
      if (t !== null && t[0] === 'Dense' && Array.isArray(t[1]) && t[1].every((x) => finite(x)))
        cells = { Dense: t[1] };
      else if (t !== null && t[0] === 'Sparse' && Array.isArray(t[1]))
        cells = {
          Sparse: t[1].flatMap((c: unknown) => {
            if (!isRec(c) || !finite(c['x']) || !finite(c['y']) || !finite(c['z']) || !finite(c['node'])) return [];
            return [{ x: c['x'], y: c['y'], z: c['z'], node: c['node'] }];
          }),
        };
      else if (o['cells'] !== undefined) cx.report(`${p}/cells`, 'expected Dense or Sparse cells');
      return {
        type,
        width: uint(cx, o, 'width', 1, p),
        height: uint(cx, o, 'height', 1, p),
        depth: uint(cx, o, 'depth', 1, p),
        cells,
        cell_size_m: vec3(cx, o, 'cell_size_m', [0.0333, 0.0333, 0.0333], p),
        node_count: numOrNull(cx, o, 'node_count', p),
        strings: numList(cx, o, 'strings', [], p, true),
        strand_hint: numListOrNull(cx, o, 'strand_hint', p, true),
      };
    }
    case 'Cube': {
      const w = rec(o['wiring']);
      const wp = `${p}/wiring`;
      const s = rec(w['start']);
      return {
        type,
        width: uint(cx, o, 'width', 8, p),
        height: uint(cx, o, 'height', 8, p),
        depth: uint(cx, o, 'depth', 8, p),
        strings: uint(cx, o, 'strings', 1, p),
        wiring: {
          strand_axis: oneOf(cx, w, 'strand_axis', AXES, 'X', wp),
          layer_axis: oneOf(cx, w, 'layer_axis', AXES, 'Z', wp),
          start: {
            x_max: bool(cx, s, 'x_max', false, `${wp}/start`),
            y_max: bool(cx, s, 'y_max', false, `${wp}/start`),
            z_max: bool(cx, s, 'z_max', false, `${wp}/start`),
          },
          zigzag_strands: bool(cx, w, 'zigzag_strands', true, wp),
          zigzag_layers: bool(cx, w, 'zigzag_layers', false, wp),
        },
        pitch_m: vec3(cx, o, 'pitch_m', [0.05, 0.05, 0.05], p),
      };
    }
    case 'Sphere': {
      const t = tagged(o['nodes']);
      let nodes: Extract<PropModel, { type: 'Sphere' }>['nodes'] = { Constant: 20 };
      if (t !== null && t[0] === 'Constant' && finite(t[1])) nodes = { Constant: t[1] };
      else if (t !== null && t[0] === 'PerRing' && Array.isArray(t[1]) && t[1].every((x) => finite(x)))
        nodes = { PerRing: t[1] };
      else if (o['nodes'] !== undefined) cx.report(`${p}/nodes`, 'expected Constant or PerRing');
      return {
        type,
        rings: uint(cx, o, 'rings', 10, p),
        nodes,
        diameter_m: num(cx, o, 'diameter_m', 1, p),
        start: oneOf(cx, o, 'start', VSTARTS, 'Top', p),
        winding: oneOf(cx, o, 'winding', WINDINGS, 'Cw', p),
        zigzag: bool(cx, o, 'zigzag', false, p),
      };
    }
    case 'PointCloud': {
      const t = tagged(o['points']);
      let points: Extract<PropModel, { type: 'PointCloud' }>['points'] = { Inline: [] };
      if (t !== null && t[0] === 'Inline' && Array.isArray(t[1]))
        points = {
          Inline: t[1].map((q: unknown) => {
            const a = asVec(q, 3);
            return a === null ? null : ([a[0] ?? 0, a[1] ?? 0, a[2] ?? 0] as const);
          }),
        };
      else if (t !== null && t[0] === 'Asset' && id(t[1])) points = { Asset: t[1] };
      else if (o['points'] !== undefined) cx.report(`${p}/points`, 'expected Inline or Asset points');
      const native = o['native'];
      const nt = tagged(native);
      return {
        type,
        points,
        normals: null,
        strands: numListOrNull(cx, o, 'strands', p, true),
        strings: numList(cx, o, 'strings', [], p, true),
        native:
          nt !== null && nt[0] === 'ProjectFront'
            ? { ProjectFront: { cell_m: num(cx, rec(nt[1]), 'cell_m', 0.05, `${p}/native`) } }
            : 'Index',
        provenance: o['provenance'] === 'Csv' ? 'Csv' : 'Manual',
      };
    }
    case 'Mesh': {
      const def = defaultModel('Mesh');
      if (!id(o['asset'])) cx.report(`${p}/asset`, 'a mesh prop needs an asset id');
      return {
        ...(def as Extract<PropModel, { type: 'Mesh' }>),
        asset: id(o['asset']) ? o['asset'] : '',
        mesh_index: uint(cx, o, 'mesh_index', 0, p),
        unit_scale: num(cx, o, 'unit_scale', 1, p),
      };
    }
  }
}

// ------------------------------------------------------------------ entities

function readProp(cx: Ctx, key: string, v: unknown, path: string): Prop | null {
  if (!isRec(v)) {
    cx.report(path, 'expected a prop object');
    return null;
  }
  const model = readModel(cx, v['model'], `${path}/model`);
  if (model === null) return null;
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    model,
    transform: transform(cx, v['transform'], `${path}/transform`),
    parent: idOrNull(cx, v, 'parent', path),
    color_model: colorModel(cx, v['color_model'], `${path}/color_model`),
    lights_per_node: Math.max(1, uint(cx, v, 'lights_per_node', 1, path)),
    reverse: bool(cx, v, 'reverse', false, path),
    hidden_nodes: nodeRanges(cx, v['hidden_nodes'], `${path}/hidden_nodes`),
    tags: strList(cx, v, 'tags', path),
    enabled: bool(cx, v, 'enabled', true, path),
    notes: str(cx, v, 'notes', '', path),
    locked: bool(cx, v, 'locked', false, path),
    buffer_style:
      v['buffer_style'] === undefined || v['buffer_style'] === null
        ? null
        : bufferStyle(cx, v['buffer_style'], `${path}/buffer_style`),
  };
}

function readAssembly(cx: Ctx, key: string, v: Rec, path: string): Assembly {
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    parent: idOrNull(cx, v, 'parent', path),
    transform: transform(cx, v['transform'], `${path}/transform`),
    locked: bool(cx, v, 'locked', false, path),
  };
}

function readGroupMember(v: unknown): GroupMember | null {
  if (!isRec(v)) return null;
  switch (v['kind']) {
    case 'emitter': {
      const e = readEmitterId(v['id']);
      return e === null ? null : { kind: 'emitter', id: e };
    }
    case 'sub_prop':
      return id(v['prop']) && id(v['sub']) ? { kind: 'sub_prop', prop: v['prop'], sub: v['sub'] } : null;
    case 'group':
      return id(v['id']) ? { kind: 'group', id: v['id'] } : null;
    default:
      return null;
  }
}

function readGroup(cx: Ctx, key: string, v: Rec, path: string): Group {
  const raw = Array.isArray(v['members']) ? v['members'] : [];
  const members: GroupMember[] = [];
  raw.forEach((m: unknown, i) => {
    const r = readGroupMember(m);
    if (r === null) cx.report(`${path}/members/${String(i)}`, 'invalid group member');
    else members.push(r);
  });
  const b = rec(v['buffer']);
  let buffer: GroupBufferStyle = { kind: 'default' };
  if (b['kind'] === 'style') buffer = { kind: 'style', style: bufferStyle(cx, b['style'], `${path}/buffer/style`) };
  else if (b['kind'] === 'horizontal_per_member' || b['kind'] === 'vertical_per_member') buffer = { kind: b['kind'] };
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    members,
    buffer,
    tags: strList(cx, v, 'tags', path),
  };
}

function readSubProp(cx: Ctx, key: string, v: Rec, path: string): SubProp | null {
  if (!id(v['prop'])) {
    cx.report(`${path}/prop`, 'a sub-prop needs its prop id');
    return null;
  }
  const n = rec(v['nodes']);
  let nodes: SubPropNodes;
  if (n['kind'] === 'strands')
    nodes = { kind: 'strands', strands: numList(cx, n, 'strands', [], `${path}/nodes`, true) };
  else if (n['kind'] === 'strings')
    nodes = { kind: 'strings', strings: numList(cx, n, 'strings', [], `${path}/nodes`, true) };
  else nodes = { kind: 'ranges', nodes: nodeRanges(cx, n['nodes'], `${path}/nodes/nodes`) };
  const b = rec(v['buffer']);
  let buffer: SubPropBuffer = { kind: 'parent_crop' };
  if (b['kind'] === 'line') buffer = { kind: 'line' };
  else if (b['kind'] === 'style')
    buffer = { kind: 'style', style: bufferStyle(cx, b['style'], `${path}/buffer/style`) };
  return { id: id(v['id']) ? v['id'] : key, prop: v['prop'], name: str(cx, v, 'name', '', path), nodes, buffer };
}

function readScenery(cx: Ctx, key: string, v: Rec, path: string): Scenery | null {
  const k = rec(v['kind']);
  let kind: SceneryKindSpec;
  const kp = `${path}/kind`;
  if (k['kind'] === 'image' && id(k['asset']))
    kind = { kind: 'image', asset: k['asset'], size_m: vec2(cx, k, 'size_m', [1, 1], kp) };
  else if (k['kind'] === 'mesh' && id(k['asset'])) kind = { kind: 'mesh', asset: k['asset'] };
  else if (k['kind'] === 'box')
    kind = {
      kind: 'box',
      size_m: vec3(cx, k, 'size_m', [1, 1, 1], kp),
      color: vec3(cx, k, 'color', [0.5, 0.5, 0.5], kp),
    };
  else {
    cx.report(kp, 'unknown scenery kind');
    return null;
  }
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    kind,
    transform: transform(cx, v['transform'], `${path}/transform`),
    parent: idOrNull(cx, v, 'parent', path),
    opacity: num(cx, v, 'opacity', 1, path),
    locked: bool(cx, v, 'locked', false, path),
  };
}

function readCamera(cx: Ctx, v: unknown, path: string): CameraSpec {
  const c = rec(v);
  return {
    eye: vec3(cx, c, 'eye', [0, 1.7, 10], path),
    target: vec3(cx, c, 'target', [0, 1, 0], path),
    up: vec3(cx, c, 'up', [0, 1, 0], path),
    fov_deg: numOrNull(cx, c, 'fov_deg', path),
    ortho_half_height_m: num(cx, c, 'ortho_half_height_m', 1, path),
  };
}

function readView(cx: Ctx, key: string, v: Rec, path: string): View {
  const hidden = (Array.isArray(v['hidden']) ? v['hidden'] : []).flatMap((e: unknown) => {
    const r = readEmitterId(e);
    return r === null ? [] : [r];
  });
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    camera: readCamera(cx, v['camera'], `${path}/camera`),
    hidden,
  };
}

function basis(cx: Ctx, v: unknown, path: string): ViewBasis {
  const b = rec(v);
  return {
    origin: vec3(cx, b, 'origin', [0, 0, 0], path),
    u: vec3(cx, b, 'u', [1, 0, 0], path),
    v: vec3(cx, b, 'v', [0, 1, 0], path),
  };
}

const FRONT_BASIS: ViewBasis = { origin: [0, 0, 0], u: [1, 0, 0], v: [0, 1, 0] };

function readProjection(cx: Ctx, v: unknown, path: string): CanvasProjection {
  if (v === undefined) return { kind: 'planar', basis: FRONT_BASIS };
  const p = rec(v);
  switch (p['kind']) {
    case 'planar':
      return { kind: 'planar', basis: basis(cx, p['basis'], `${path}/basis`) };
    case 'polar':
      return { kind: 'polar', basis: basis(cx, p['basis'], `${path}/basis`) };
    case 'perspective':
      return {
        kind: 'perspective',
        eye: vec3(cx, p, 'eye', [0, 1.7, 10], path),
        target: vec3(cx, p, 'target', [0, 1, 0], path),
        up: vec3(cx, p, 'up', [0, 1, 0], path),
        fov_deg: num(cx, p, 'fov_deg', 45, path),
      };
    case 'cylindrical':
      return {
        kind: 'cylindrical',
        origin: vec3(cx, p, 'origin', [0, 0, 0], path),
        axis: vec3(cx, p, 'axis', [0, 1, 0], path),
        zero: vec3(cx, p, 'zero', [0, 0, 1], path),
      };
    case 'spherical':
      return {
        kind: 'spherical',
        center: vec3(cx, p, 'center', [0, 0, 0], path),
        mapping: p['mapping'] === 'octahedral' ? 'octahedral' : 'equirect',
      };
    case 'custom': {
      const s = rec(p['source']);
      return s['kind'] === 'explicit'
        ? { kind: 'custom', source: { ...(s as Readonly<Record<string, Json>>), kind: 'explicit' } }
        : { kind: 'custom', source: { kind: 'native_buffer' } };
    }
    default:
      cx.report(path, 'unknown projection kind');
      return { kind: 'planar', basis: FRONT_BASIS };
  }
}

function readCanvas(cx: Ctx, key: string, v: Rec, path: string): Canvas {
  const b = rec(v['bounds']);
  const bounds: CanvasBounds =
    b['kind'] === 'fixed'
      ? {
          kind: 'fixed',
          min: vec2(cx, b, 'min', [0, 0], `${path}/bounds`),
          max: vec2(cx, b, 'max', [1, 1], `${path}/bounds`),
        }
      : { kind: 'fit', margin: num(cx, b, 'margin', 0, `${path}/bounds`) };
  const r = rec(v['resolution']);
  const resolution: CanvasResolution =
    r['kind'] === 'fixed'
      ? { kind: 'fixed', w: uint(cx, r, 'w', 64, `${path}/resolution`), h: uint(cx, r, 'h', 64, `${path}/resolution`) }
      : { kind: 'auto', max: uint(cx, r, 'max', 512, `${path}/resolution`) };
  const f = v['filter'];
  let filter: ProjFilter | null = null;
  if (isRec(f)) {
    if (f['kind'] === 'nearest' || f['kind'] === 'bilinear') filter = { kind: f['kind'] };
    else if (f['kind'] === 'area') filter = { kind: 'area', taps: uint(cx, f, 'taps', 3, `${path}/filter`) };
  }
  const fp = rec(v['footprint']);
  const footprint: FootprintMode =
    fp['kind'] === 'fixed' ? { kind: 'fixed', r: num(cx, fp, 'r', 0.05, `${path}/footprint`) } : { kind: 'knn' };
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    members: (v['members'] ?? 'All') as Json,
    projection: readProjection(cx, v['projection'], `${path}/projection`),
    bounds,
    resolution,
    aspect: oneOf(cx, v, 'aspect', ['fit', 'stretch', 'fill'] as const, 'fit', path),
    filter,
    footprint,
    edge: oneOf(cx, v, 'edge', ['clamp', 'repeat', 'transparent'] as const, 'clamp', path),
  };
}

function readStart(v: unknown): StartAddress {
  const r = rec(v);
  return r['kind'] === 'pin' && finite(r['universe']) && finite(r['channel'])
    ? { kind: 'pin', universe: r['universe'], channel: r['channel'] }
    : { kind: 'auto' };
}

function readRun(cx: Ctx, v: unknown, path: string): PortRun | null {
  const t = tagged(v);
  if (t !== null && t[0] === 'Gap') return { Gap: { nodes: uint(cx, rec(t[1]), 'nodes', 0, `${path}/Gap`) } };
  if (t !== null && t[0] === 'String') {
    const s = rec(t[1]);
    const emitter = readEmitterId(s['emitter']);
    if (emitter === null) {
      cx.report(`${path}/String/emitter`, 'invalid emitter');
      return null;
    }
    const n = s['nodes'];
    const nodes = isRec(n) && finite(n['start']) && finite(n['end']) ? { start: n['start'], end: n['end'] } : null;
    return {
      String: {
        emitter,
        string: uint(cx, s, 'string', 0, `${path}/String`),
        nodes,
        mirror: bool(cx, s, 'mirror', false, `${path}/String`),
        start: readStart(s['start']),
      },
    };
  }
  cx.report(path, 'invalid port run');
  return null;
}

function readPort(cx: Ctx, v: unknown, i: number, path: string): Port {
  const o = rec(v);
  const runs = (Array.isArray(o['runs']) ? o['runs'] : []).flatMap((r: unknown, k) => {
    const x = readRun(cx, r, `${path}/runs/${String(k)}`);
    return x === null ? [] : [x];
  });
  const addressing = o['addressing'];
  const at = tagged(addressing);
  const co = o['color_order'];
  return {
    index: uint(cx, o, 'index', i + 1, path),
    kind: oneOf(cx, o, 'kind', ['Pixel', 'Dmx', 'Virtual'] as const, 'Pixel', path),
    addressing:
      at !== null && at[0] === 'Absolute'
        ? {
            Absolute: {
              universe: uint(cx, rec(at[1]), 'universe', 1, `${path}/addressing`),
              start_channel: uint(cx, rec(at[1]), 'start_channel', 1, `${path}/addressing`),
            },
          }
        : addressing === 'PortNative'
          ? 'PortNative'
          : 'Sequential',
    ic: typeof o['ic'] === 'string' ? o['ic'] : null,
    color_order:
      typeof co === 'string'
        ? co
        : isRec(co) && Array.isArray(co['Custom'])
          ? { Custom: co['Custom'] as readonly Json[] }
          : null,
    null_pixels_start: uint(cx, o, 'null_pixels_start', 0, path),
    null_pixels_end: uint(cx, o, 'null_pixels_end', 0, path),
    reverse: bool(cx, o, 'reverse', false, path),
    grouping: (o['grouping'] ?? null) as Json,
    output: (o['output'] ?? null) as Json,
    max_pixels: numOrNull(cx, o, 'max_pixels', path),
    runs,
  };
}

function readController(cx: Ctx, key: string, v: Rec, path: string): Controller {
  const t = v['transport'];
  const tt = tagged(t);
  const transportValue: Controller['transport'] =
    tt !== null && tt[0] === 'Udp'
      ? {
          Udp: {
            ip: str(cx, rec(tt[1]), 'ip', '0.0.0.0', `${path}/transport/Udp`),
            port: numOrNull(cx, rec(tt[1]), 'port', `${path}/transport/Udp`),
          },
        }
      : 'Virtual';
  const ports = (Array.isArray(v['ports']) ? v['ports'] : []).map((p: unknown, i) =>
    readPort(cx, p, i, `${path}/ports/${String(i)}`),
  );
  return {
    id: id(v['id']) ? v['id'] : key,
    name: str(cx, v, 'name', '', path),
    transport: transportValue,
    output: (v['output'] ?? null) as Json,
    ports,
    enabled: bool(cx, v, 'enabled', true, path),
    tags: strList(cx, v, 'tags', path),
    vendor: (v['vendor'] ?? null) as Json,
  };
}

function readSettings(cx: Ctx, v: unknown, path: string): StageSettings {
  const s = rec(v);
  const f = rec(s['default_projection_filter']);
  return {
    max_pixels: uint(cx, s, 'max_pixels', 2_000_000, path),
    floor_y: num(cx, s, 'floor_y', 0, path),
    display_units: oneOf(cx, s, 'display_units', ['metric', 'imperial'] as const, 'metric', path),
    default_canvas: idOrNull(cx, s, 'default_canvas', path),
    default_projection_filter:
      f['kind'] === 'nearest' || f['kind'] === 'bilinear'
        ? { kind: f['kind'] }
        : { kind: 'area', taps: uint(cx, f, 'taps', 3, `${path}/default_projection_filter`) },
    knn_k: uint(cx, s, 'knn_k', 6, path),
  };
}

/** Reads an `IdMap` section: each entry through `read`; non-objects are dropped and reported. */
function idMap<T>(
  cx: Ctx,
  v: unknown,
  path: string,
  read: (key: string, value: Rec, path: string) => T | null,
): Readonly<Record<EntityId, T>> {
  if (v === undefined) return {};
  if (!isRec(v)) {
    cx.report(path, 'expected an id map');
    return {};
  }
  const out: Record<EntityId, T> = {};
  for (const [k, x] of Object.entries(v)) {
    const p = `${path}/${esc(k)}`;
    if (!isRec(x)) {
      cx.report(p, 'expected an object');
      continue;
    }
    const r = read(k, x, p);
    if (r !== null) out[k] = r;
  }
  return out;
}

function idList(v: unknown): EntityId[] {
  return Array.isArray(v) ? v.filter(id) : [];
}

const memo = new WeakMap<object, StageRead>();
const EMPTY_READ: StageRead = { doc: readStageUncached({}).doc, issues: [] };

/** Validates `/stage` of the mirror. Never throws on bad data; reports issues instead. */
export function readStage(stageJson: unknown): StageRead {
  if (!isRec(stageJson))
    return stageJson === undefined
      ? EMPTY_READ
      : { ...EMPTY_READ, issues: [{ path: '/stage', message: 'expected an object' }] };
  const hit = memo.get(stageJson);
  if (hit !== undefined) return hit;
  const r = readStageUncached(stageJson);
  memo.set(stageJson, r);
  return r;
}

/**
 * Per-entry memo: a prop object that did not change (immer structural sharing)
 * reads to the same `Prop` object, so React consumers keep referential equality.
 */
const propMemo = new WeakMap<object, { readonly prop: Prop | null; readonly issues: readonly ReadIssue[] }>();

function readStageUncached(s: Rec): StageRead {
  const cx = new Ctx();
  const props = idMap(cx, s['props'], '/stage/props', (k, v, p) => {
    const hit = propMemo.get(v);
    if (hit !== undefined) {
      cx.issues.push(...hit.issues);
      return hit.prop;
    }
    const local = new Ctx();
    const prop = readProp(local, k, v, p);
    propMemo.set(v, { prop, issues: local.issues });
    cx.issues.push(...local.issues);
    return prop;
  });
  const emitterOrder = (Array.isArray(s['emitter_order']) ? s['emitter_order'] : []).flatMap((e: unknown) => {
    const r = readEmitterId(e);
    return r === null ? [] : [r];
  });
  const selections = idMap<NamedSelection>(cx, s['selections'], '/stage/selections', (k, v, p) => ({
    id: id(v['id']) ? v['id'] : k,
    name: str(cx, v, 'name', '', p),
    expr: (v['expr'] ?? 'None') as Json,
  }));
  const doc: StageDoc = {
    settings: readSettings(cx, s['settings'], '/stage/settings'),
    props,
    emitter_order: emitterOrder,
    selections,
    controllers: idMap(cx, s['controllers'], '/stage/controllers', (k, v, p) => readController(cx, k, v, p)),
    controller_order: idList(s['controller_order']),
    assemblies: idMap(cx, s['assemblies'], '/stage/assemblies', (k, v, p) => readAssembly(cx, k, v, p)),
    groups: idMap(cx, s['groups'], '/stage/groups', (k, v, p) => readGroup(cx, k, v, p)),
    subprops: idMap(cx, s['subprops'], '/stage/subprops', (k, v, p) => readSubProp(cx, k, v, p)),
    canvases: idMap(cx, s['canvases'], '/stage/canvases', (k, v, p) => readCanvas(cx, k, v, p)),
    canvas_order: idList(s['canvas_order']),
    scenery: idMap(cx, s['scenery'], '/stage/scenery', (k, v, p) => readScenery(cx, k, v, p)),
    views: idMap(cx, s['views'], '/stage/views', (k, v, p) => readView(cx, k, v, p)),
  };
  return { doc, issues: cx.issues };
}

// ------------------------------------------------------------------ derived views

const orderMemo = new WeakMap<StageDoc, readonly EmitterId[]>();

/** The effective emitter order: `emitter_order` (existing props, first occurrence), then unlisted props by id. */
export function effectiveEmitterOrder(doc: StageDoc): readonly EmitterId[] {
  const hit = orderMemo.get(doc);
  if (hit !== undefined) return hit;
  const seen = new Set<EntityId>();
  const out: EmitterId[] = [];
  for (const e of doc.emitter_order) {
    if (!('Prop' in e) || !(e.Prop in doc.props) || seen.has(e.Prop)) continue;
    seen.add(e.Prop);
    out.push(e);
  }
  for (const pid of Object.keys(doc.props).sort()) if (!seen.has(pid)) out.push({ Prop: pid });
  orderMemo.set(doc, out);
  return out;
}

/** Position of each prop in the effective emitter order. */
export function emitterOrderIndex(doc: StageDoc): ReadonlyMap<EntityId, number> {
  const m = new Map<EntityId, number>();
  effectiveEmitterOrder(doc).forEach((e, i) => {
    if ('Prop' in e) m.set(e.Prop, i);
  });
  return m;
}

const treeMemo = new WeakMap<StageDoc, readonly PropsTreeNode[]>();

/** The props list tree (assemblies first-level, then unparented props in emitter order). */
export function propsTree(doc: StageDoc): readonly PropsTreeNode[] {
  const hit = treeMemo.get(doc);
  if (hit !== undefined) return hit;
  const order = emitterOrderIndex(doc);
  const byName = (a: Assembly, b: Assembly): number => a.name.localeCompare(b.name) || a.id.localeCompare(b.id);
  // A parent that does not exist (or a cycle) puts the entry at the top level.
  const validParent = (start: EntityId | null): EntityId | null => {
    if (start === null || !(start in doc.assemblies)) return null;
    let cur: EntityId | null = start;
    const seen = new Set<EntityId>();
    while (cur !== null) {
      if (seen.has(cur)) return null;
      seen.add(cur);
      cur = doc.assemblies[cur]?.parent ?? null;
      if (cur !== null && !(cur in doc.assemblies)) cur = null;
    }
    return start;
  };
  const childAssemblies = new Map<EntityId | null, Assembly[]>();
  for (const a of Object.values(doc.assemblies)) {
    const parent = a.parent !== null && a.parent !== a.id ? validParent(a.parent) : null;
    const list = childAssemblies.get(parent) ?? [];
    list.push(a);
    childAssemblies.set(parent, list);
  }
  const childProps = new Map<EntityId | null, Prop[]>();
  for (const p of Object.values(doc.props)) {
    const parent = validParent(p.parent);
    const list = childProps.get(parent) ?? [];
    list.push(p);
    childProps.set(parent, list);
  }
  const visiting = new Set<EntityId>();
  const build = (parent: EntityId | null): PropsTreeNode[] => {
    const out: PropsTreeNode[] = [];
    for (const a of (childAssemblies.get(parent) ?? []).sort(byName)) {
      if (visiting.has(a.id)) continue;
      visiting.add(a.id);
      out.push({ kind: 'assembly', assembly: a, children: build(a.id) });
      visiting.delete(a.id);
    }
    const props = (childProps.get(parent) ?? []).sort((a, b) => (order.get(a.id) ?? 0) - (order.get(b.id) ?? 0));
    for (const p of props)
      out.push({
        kind: 'prop',
        prop: p,
        order: order.get(p.id) ?? 0,
        model: p.model.type,
        nodes: modelNodeCount(p.model) ?? 0,
      });
    return out;
  };
  const tree = build(null);
  treeMemo.set(doc, tree);
  return tree;
}

const summaryMemo = new WeakMap<Prop, PropSummary>();

export function summarizeProp(prop: Prop): PropSummary {
  const hit = summaryMemo.get(prop);
  if (hit !== undefined) return hit;
  const s: PropSummary = {
    id: prop.id,
    name: prop.name,
    model: prop.model.type,
    nodes: modelNodeCount(prop.model) ?? 0,
    strings: modelStrings(prop.model),
    locked: prop.locked,
    enabled: prop.enabled,
    tags: prop.tags,
  };
  summaryMemo.set(prop, s);
  return s;
}

/** Every tag in use, sorted, with usage counts (tag chips autocomplete, filter). */
export function tagIndex(doc: StageDoc): ReadonlyMap<string, number> {
  const counts = new Map<string, number>();
  const add = (tags: readonly string[]): void => {
    for (const t of tags) counts.set(t, (counts.get(t) ?? 0) + 1);
  };
  for (const p of Object.values(doc.props)) add(p.tags);
  for (const g of Object.values(doc.groups)) add(g.tags);
  return new Map([...counts].sort(([a], [b]) => a.localeCompare(b)));
}

/** Canvases in slot order (`canvas_order` first, then the rest by id). */
export function orderedCanvases(doc: StageDoc): readonly Canvas[] {
  const seen = new Set<EntityId>();
  const out: Canvas[] = [];
  for (const cid of doc.canvas_order) {
    const c = doc.canvases[cid];
    if (c === undefined || seen.has(cid)) continue;
    seen.add(cid);
    out.push(c);
  }
  for (const cid of Object.keys(doc.canvases).sort()) {
    const c = doc.canvases[cid];
    if (c !== undefined && !seen.has(cid)) out.push(c);
  }
  return out;
}
