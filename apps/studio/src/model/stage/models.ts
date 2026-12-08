/**
 * Per-model knowledge the editors need without the engine (03 §5): the serde
 * defaults of every M1 model (`lux-model::doc::{stage, stage_models}`
 * `Default` impls, used by the place-prop tool and by readers for missing
 * fields), node and string counts, an approximate extent (the 07 §10.9
 * "geometry unavailable" boxes and the place ghost), and the field
 * descriptors the parametric prop inspector renders (07 §9.3: forms generated
 * from the model schema, with custom widgets for the structured fields).
 *
 * Counts follow the `lux-stage::models` generators; the engine's compiled
 * count (B1 `stage.emitters`) wins wherever it is available.
 *
 * Owner: stage agent.
 */

import { type Vec3 } from '../json';
import { type PropModel, type PropModelType } from './doc';

/** Display name of each model type (place browser, inspector header). */
export const MODEL_LABELS: Readonly<Record<PropModelType, string>> = {
  Line: 'Line',
  Matrix: 'Matrix',
  Arches: 'Arches',
  Circle: 'Circle',
  Wreath: 'Wreath',
  Tree: 'Tree',
  Star: 'Star',
  Spinner: 'Spinner',
  Icicles: 'Icicles',
  WindowFrame: 'Window frame',
  CandyCane: 'Candy cane',
  Polyline: 'Polyline',
  CustomGrid: 'Custom grid',
  Cube: 'Cube',
  Sphere: 'Sphere',
  PointCloud: 'Point cloud',
  Mesh: 'Mesh',
};

/** Glyph per model type (props list rows, place browser). */
export const MODEL_GLYPHS: Readonly<Record<PropModelType, string>> = {
  Line: '━',
  Matrix: '▦',
  Arches: '⌒',
  Circle: '◯',
  Wreath: '❍',
  Tree: '▲',
  Star: '★',
  Spinner: '✲',
  Icicles: '⫶',
  WindowFrame: '▢',
  CandyCane: '⸮',
  Polyline: '〰',
  CustomGrid: '⊞',
  Cube: '◫',
  Sphere: '◍',
  PointCloud: '⁘',
  Mesh: '◇',
};

/**
 * The serde default of a model type (`Default` impls of the param structs).
 * `Mesh` needs an asset, so its default has none (`asset: ''`) and the place
 * browser asks for one before it can be added.
 */
export function defaultModel(type: PropModelType): PropModel {
  const layout = { strings: 16, nodes_per_string: 50, strands_per_string: 1 };
  switch (type) {
    case 'Line':
      return { type, nodes: 50, strings: 1, length_m: 1, spacing: 'Centers' };
    case 'Matrix':
      return {
        type,
        layout,
        orientation: 'Horizontal',
        start: 'BottomLeft',
        zigzag: true,
        size_m: null,
        pitch_m: null,
      };
    case 'Arches':
      return {
        type,
        arches: 1,
        nodes_per_arch: 50,
        arc_deg: 180,
        width_m: 2,
        height_m: 1,
        gap_m: 0.2,
        spacing: 'Centers',
        layers: 1,
      };
    case 'Circle':
    case 'Wreath':
      return {
        type,
        rings: [50],
        outer_diameter_m: 1,
        inner_ratio: 0.3,
        start_angle_deg: 90,
        winding: 'Cw',
        inside_out: false,
        spacing: 'Centers',
      };
    case 'Tree':
      return {
        type,
        layout,
        kind: 'Round360',
        height_m: 3,
        base_diameter_m: 2,
        top_ratio: 0,
        degrees: 360,
        rotation_deg: 0,
        spiral_turns: 0,
        start: 'Bottom',
        zigzag: true,
        winding: 'Ccw',
      };
    case 'Star':
      return {
        type,
        points: 5,
        nodes: 100,
        layers: [1],
        layer_nodes: null,
        outer_diameter_m: 1,
        inner_ratio: 0.382,
        start_vertex: 0,
        winding: 'Cw',
      };
    case 'Spinner':
      return {
        type,
        layout: { strings: 1, nodes_per_string: 60, strands_per_string: 6 },
        diameter_m: 1,
        hollow: 0.2,
        arc_deg: 360,
        start_angle_deg: 90,
        zigzag: false,
        winding: 'Cw',
      };
    case 'Icicles':
      return {
        type,
        strings: 1,
        nodes_per_string: 100,
        drop_pattern: [3, 4, 5, 4],
        width_m: 3,
        max_drop_m: 0.4,
        drop_path: 'DownOnly',
        drop_spacing_m: null,
      };
    case 'WindowFrame':
      return { type, top: 30, sides: 40, bottom: 30, width_m: 1, height_m: 1.3, start: 'BottomLeft', winding: 'Cw' };
    case 'CandyCane':
      return { type, canes: 1, nodes_per_cane: 50, height_m: 1, hook_ratio: 0.4, reverse_hook: false, gap_m: 0.2 };
    case 'Polyline':
      return {
        type,
        vertices: [
          { p: [0, 0, 0], handle_in: null, handle_out: null, break_after: false },
          { p: [1, 0, 0], handle_in: null, handle_out: null, break_after: false },
        ],
        node_assignment: { Total: { nodes: 50 } },
        corner_nodes: 'None',
        strings: [],
      };
    case 'CustomGrid':
      return {
        type,
        width: 1,
        height: 1,
        depth: 1,
        cells: { Sparse: [] },
        cell_size_m: [0.0333, 0.0333, 0.0333],
        node_count: null,
        strings: [],
        strand_hint: null,
      };
    case 'Cube':
      return {
        type,
        width: 8,
        height: 8,
        depth: 8,
        strings: 1,
        wiring: {
          strand_axis: 'X',
          layer_axis: 'Z',
          start: { x_max: false, y_max: false, z_max: false },
          zigzag_strands: true,
          zigzag_layers: false,
        },
        pitch_m: [0.05, 0.05, 0.05],
      };
    case 'Sphere':
      return { type, rings: 10, nodes: { Constant: 20 }, diameter_m: 1, start: 'Top', winding: 'Cw', zigzag: false };
    case 'PointCloud':
      return {
        type,
        points: { Inline: [] },
        normals: null,
        strands: null,
        strings: [],
        native: 'Index',
        provenance: 'Manual',
      };
    case 'Mesh':
      return { type, asset: '', mesh_index: 0, mode: { Vertices: { order: 'FileOrder' } }, unit_scale: 1 };
  }
}

function sum(v: readonly number[]): number {
  let s = 0;
  for (const x of v) s += x;
  return s;
}

/** `lux_stage::models::BEZIER_TOLERANCE_M`: flatness at which a cubic segment counts as straight. */
const BEZIER_TOLERANCE_M = 0.0005;
/** `lux_stage::geometry::MAX_NODES_PER_PROP`. */
const MAX_NODES_PER_PROP = 1_048_576;

function lerp3(a: Vec3, b: Vec3, t: number): Vec3 {
  return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t];
}

function dist3(a: Vec3, b: Vec3): number {
  return Math.hypot(b[0] - a[0], b[1] - a[1], b[2] - a[2]);
}

function lineDist(p: Vec3, a: Vec3, b: Vec3): number {
  const ab: Vec3 = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
  const len2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
  if (len2 <= 0) return dist3(p, a);
  const t = ((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1] + (p[2] - a[2]) * ab[2]) / len2;
  return dist3(p, lerp3(a, b, t));
}

/** Arc length of a cubic, flattened exactly like `lux_stage::models::flatten_cubic`. */
function cubicLength(c: readonly [Vec3, Vec3, Vec3, Vec3], depth: number): number {
  const flat = Math.max(lineDist(c[1], c[0], c[3]), lineDist(c[2], c[0], c[3]));
  if (depth >= 16 || flat < BEZIER_TOLERANCE_M) return dist3(c[0], c[3]);
  const ab = lerp3(c[0], c[1], 0.5);
  const bc = lerp3(c[1], c[2], 0.5);
  const cd = lerp3(c[2], c[3], 0.5);
  const abc = lerp3(ab, bc, 0.5);
  const bcd = lerp3(bc, cd, 0.5);
  const mid = lerp3(abc, bcd, 0.5);
  return cubicLength([c[0], ab, abc, mid], depth + 1) + cubicLength([mid, bcd, cd, c[3]], depth + 1);
}

/** Lengths of the lit segments (a vertex with `break_after` starts no segment), as the engine measures them. */
function polylineSegmentLengths(m: Extract<PropModel, { type: 'Polyline' }>): number[] {
  const out: number[] = [];
  for (let i = 1; i < m.vertices.length; i++) {
    const a = m.vertices[i - 1];
    const b = m.vertices[i];
    if (a === undefined || b === undefined || a.break_after) continue;
    out.push(
      a.handle_out !== null || b.handle_in !== null
        ? cubicLength([a.p, a.handle_out ?? a.p, b.handle_in ?? b.p, b.p], 0)
        : dist3(a.p, b.p),
    );
  }
  return out;
}

/** Pitch assignment: each lit segment gets `round(length / pitch)` nodes, at least one (03 §5.12). */
function polylinePitchNodes(m: Extract<PropModel, { type: 'Polyline' }>, pitch: number): number {
  if (!(pitch > 0)) return 0;
  return sum(
    polylineSegmentLengths(m).map((len) => Math.min(MAX_NODES_PER_PROP, Math.max(1, Math.round(len / pitch)))),
  );
}

/**
 * Model nodes including hidden ones (`lux-stage::models` counts). `null` when
 * the count needs an asset (`Mesh`, asset-backed point clouds).
 */
export function modelNodeCount(m: PropModel): number | null {
  switch (m.type) {
    case 'Line':
      return m.nodes;
    case 'Matrix':
      return m.panels === undefined
        ? m.layout.strings * m.layout.nodes_per_string
        : m.panels.panel.w * m.panels.panel.h * m.panels.panels_x * m.panels.panels_y;
    case 'Arches':
      return m.arches * m.nodes_per_arch * m.layers;
    case 'Circle':
    case 'Wreath':
      return sum(m.rings);
    case 'Tree':
    case 'Spinner':
      return m.layout.strings * m.layout.nodes_per_string;
    case 'Star':
      return m.layer_nodes === null ? m.nodes * m.layers.length : sum(m.layer_nodes);
    case 'Icicles':
      return m.strings * m.nodes_per_string;
    case 'WindowFrame':
      return m.top + 2 * m.sides + m.bottom;
    case 'CandyCane':
      return m.canes * m.nodes_per_cane;
    case 'Polyline': {
      const a = m.node_assignment;
      if ('Total' in a) return a.Total.nodes;
      if ('PerSegment' in a) return sum(a.PerSegment.nodes);
      return polylinePitchNodes(m, a.Pitch.pitch_m);
    }
    case 'CustomGrid': {
      if (m.node_count !== null) return m.node_count;
      let max = 0;
      if ('Dense' in m.cells) for (const n of m.cells.Dense) max = Math.max(max, n);
      else for (const c of m.cells.Sparse) max = Math.max(max, c.node);
      return max;
    }
    case 'Cube':
      return m.width * m.height * m.depth;
    case 'Sphere':
      return 'Constant' in m.nodes ? m.nodes.Constant * m.rings : sum(m.nodes.PerRing);
    case 'PointCloud':
      return 'Inline' in m.points ? m.points.Inline.length : null;
    case 'Mesh':
      return null;
  }
}

/** Physical strings (wire runs from the controller) of a model. */
export function modelStrings(m: PropModel): number {
  switch (m.type) {
    case 'Line':
    case 'Icicles':
    case 'Cube':
      return Math.max(1, m.strings);
    case 'Matrix':
      return m.panels === undefined
        ? Math.max(1, m.layout.strings)
        : Math.max(1, m.panels.panels_x * m.panels.panels_y);
    case 'Tree':
    case 'Spinner':
      return Math.max(1, m.layout.strings);
    case 'Polyline':
    case 'CustomGrid':
    case 'PointCloud':
      return Math.max(1, m.strings.length);
    case 'Arches':
    case 'Circle':
    case 'Wreath':
    case 'Star':
    case 'WindowFrame':
    case 'CandyCane':
    case 'Sphere':
    case 'Mesh':
      return 1;
  }
}

/** `[w, h, d]` in metres of the model's local bounding box (approximate for curved models). */
export function modelExtent(m: PropModel): Vec3 {
  const pitch = 1 / 30;
  switch (m.type) {
    case 'Line':
      return [m.length_m, 0, 0];
    case 'Matrix': {
      const cols = m.panels === undefined ? m.layout.nodes_per_string : m.panels.panel.w * m.panels.panels_x;
      const rows = m.panels === undefined ? m.layout.strings : m.panels.panel.h * m.panels.panels_y;
      const [w, h] = m.orientation === 'Horizontal' ? [cols, rows] : [rows, cols];
      if (m.size_m !== null) return [m.size_m[0], m.size_m[1], 0];
      const p = m.pitch_m ?? [pitch, pitch];
      return [Math.max(0, w - 1) * p[0], Math.max(0, h - 1) * p[1], 0];
    }
    case 'Arches':
      return [m.arches * m.width_m + Math.max(0, m.arches - 1) * m.gap_m, m.height_m, 0];
    case 'Circle':
    case 'Wreath':
    case 'Star':
      return [m.outer_diameter_m, m.outer_diameter_m, 0];
    case 'Tree':
      return [m.base_diameter_m, m.height_m, m.kind === 'Round360' ? m.base_diameter_m : 0];
    case 'Spinner':
      return [m.diameter_m, m.diameter_m, 0];
    case 'Icicles':
      return [m.width_m, m.max_drop_m, 0];
    case 'WindowFrame':
      return [m.width_m, m.height_m, 0];
    case 'CandyCane':
      return [m.canes * m.height_m * m.hook_ratio + Math.max(0, m.canes - 1) * m.gap_m, m.height_m, 0];
    case 'Polyline':
      return boundsSize(m.vertices.map((v) => v.p));
    case 'CustomGrid':
      return [m.width * m.cell_size_m[0], m.height * m.cell_size_m[1], m.depth * m.cell_size_m[2]];
    case 'Cube':
      return [
        Math.max(0, m.width - 1) * m.pitch_m[0],
        Math.max(0, m.height - 1) * m.pitch_m[1],
        Math.max(0, m.depth - 1) * m.pitch_m[2],
      ];
    case 'Sphere':
      return [m.diameter_m, m.diameter_m, m.diameter_m];
    case 'PointCloud':
      return 'Inline' in m.points ? boundsSize(m.points.Inline.filter((p): p is Vec3 => p !== null)) : [1, 1, 1];
    case 'Mesh':
      return [1, 1, 1];
  }
}

function boundsSize(points: readonly Vec3[]): Vec3 {
  if (points.length === 0) return [0, 0, 0];
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (const p of points)
    for (let k = 0; k < 3; k++) {
      const c = p[k] ?? 0;
      min[k] = Math.min(min[k] ?? c, c);
      max[k] = Math.max(max[k] ?? c, c);
    }
  return [(max[0] ?? 0) - (min[0] ?? 0), (max[1] ?? 0) - (min[1] ?? 0), (max[2] ?? 0) - (min[2] ?? 0)];
}

// ------------------------------------------------------------------ inspector field descriptors

export type FieldUnit = 'm' | 'deg' | 'ratio' | 'count';

export type ModelFieldKind =
  | { readonly k: 'int'; readonly min: number; readonly max: number }
  | {
      readonly k: 'float';
      readonly unit: FieldUnit;
      readonly min: number;
      readonly max: number;
      readonly step: number;
    }
  | { readonly k: 'enum'; readonly options: readonly string[] }
  | { readonly k: 'bool' }
  | { readonly k: 'intList'; readonly min: number }
  | { readonly k: 'floatList'; readonly min: number; readonly max: number }
  | { readonly k: 'vec2'; readonly nullable: boolean }
  | { readonly k: 'vec3'; readonly unit: FieldUnit }
  /** Polyline `node_assignment` (Total / PerSegment / Pitch). */
  | { readonly k: 'nodeAssignment' }
  /** Sphere `nodes` (Constant / PerRing). */
  | { readonly k: 'ringNodes' }
  /** Polyline vertex list. */
  | { readonly k: 'vertices' }
  /** Read-only summary (grid cells, point data, mesh asset). */
  | { readonly k: 'summary' };

export type FieldGroup = 'Nodes' | 'Wiring' | 'Size';

export interface ModelField {
  /** JSON-pointer suffix inside the model (`layout/strings`). */
  readonly key: string;
  readonly label: string;
  readonly group: FieldGroup;
  readonly kind: ModelFieldKind;
}

const MAX_NODES = 1_000_000;
const count = (min = 1, max = MAX_NODES): ModelFieldKind => ({ k: 'int', min, max });
const metres = (min = 0.001, max = 1000): ModelFieldKind => ({ k: 'float', unit: 'm', min, max, step: 0.01 });
const degrees = (min = -360, max = 360): ModelFieldKind => ({ k: 'float', unit: 'deg', min, max, step: 1 });
const ratio = (min = 0, max = 1): ModelFieldKind => ({ k: 'float', unit: 'ratio', min, max, step: 0.01 });
const options = (...o: string[]): ModelFieldKind => ({ k: 'enum', options: o });
const bool: ModelFieldKind = { k: 'bool' };
const CORNERS = options('BottomLeft', 'BottomRight', 'TopLeft', 'TopRight');
const WINDING = options('Cw', 'Ccw');
const SPACING = options('Centers', 'Endpoints');
const VSTART = options('Bottom', 'Top');

const layoutFields = (prefix = 'layout'): ModelField[] => [
  { key: `${prefix}/strings`, label: 'Strings', group: 'Nodes', kind: count() },
  { key: `${prefix}/nodes_per_string`, label: 'Nodes per string', group: 'Nodes', kind: count() },
  { key: `${prefix}/strands_per_string`, label: 'Strands per string', group: 'Nodes', kind: count() },
];

/** Field descriptors per model type, in inspector order. */
export const MODEL_FIELDS: Readonly<Record<PropModelType, readonly ModelField[]>> = {
  Line: [
    { key: 'nodes', label: 'Nodes', group: 'Nodes', kind: count() },
    { key: 'strings', label: 'Strings', group: 'Nodes', kind: count() },
    { key: 'length_m', label: 'Length', group: 'Size', kind: metres() },
    { key: 'spacing', label: 'Spacing', group: 'Size', kind: SPACING },
  ],
  Matrix: [
    ...layoutFields(),
    { key: 'orientation', label: 'Orientation', group: 'Wiring', kind: options('Horizontal', 'Vertical') },
    { key: 'start', label: 'Start corner', group: 'Wiring', kind: CORNERS },
    { key: 'zigzag', label: 'Zigzag', group: 'Wiring', kind: bool },
    { key: 'size_m', label: 'Size', group: 'Size', kind: { k: 'vec2', nullable: true } },
    { key: 'pitch_m', label: 'Pitch', group: 'Size', kind: { k: 'vec2', nullable: true } },
  ],
  Arches: [
    { key: 'arches', label: 'Arches', group: 'Nodes', kind: count() },
    { key: 'nodes_per_arch', label: 'Nodes per arch', group: 'Nodes', kind: count() },
    { key: 'layers', label: 'Layers', group: 'Nodes', kind: count(1, 64) },
    { key: 'arc_deg', label: 'Arc', group: 'Size', kind: degrees(1, 360) },
    { key: 'width_m', label: 'Width', group: 'Size', kind: metres() },
    { key: 'height_m', label: 'Height', group: 'Size', kind: metres() },
    { key: 'gap_m', label: 'Gap', group: 'Size', kind: metres(0) },
    { key: 'spacing', label: 'Spacing', group: 'Size', kind: SPACING },
  ],
  Circle: [
    { key: 'rings', label: 'Ring nodes', group: 'Nodes', kind: { k: 'intList', min: 1 } },
    { key: 'outer_diameter_m', label: 'Diameter', group: 'Size', kind: metres() },
    { key: 'inner_ratio', label: 'Inner ratio', group: 'Size', kind: ratio() },
    { key: 'start_angle_deg', label: 'Start angle', group: 'Wiring', kind: degrees() },
    { key: 'winding', label: 'Winding', group: 'Wiring', kind: WINDING },
    { key: 'inside_out', label: 'Inside out', group: 'Wiring', kind: bool },
    { key: 'spacing', label: 'Spacing', group: 'Size', kind: SPACING },
  ],
  Wreath: [],
  Tree: [
    ...layoutFields(),
    { key: 'kind', label: 'Kind', group: 'Size', kind: options('Round360', 'Flat', 'Ribbon') },
    { key: 'height_m', label: 'Height', group: 'Size', kind: metres() },
    { key: 'base_diameter_m', label: 'Base diameter', group: 'Size', kind: metres() },
    { key: 'top_ratio', label: 'Top ratio', group: 'Size', kind: ratio() },
    { key: 'degrees', label: 'Degrees', group: 'Size', kind: degrees(1, 360) },
    { key: 'rotation_deg', label: 'Rotation', group: 'Size', kind: degrees() },
    {
      key: 'spiral_turns',
      label: 'Spiral turns',
      group: 'Size',
      kind: { k: 'float', unit: 'count', min: -1000, max: 1000, step: 0.25 },
    },
    { key: 'start', label: 'Start', group: 'Wiring', kind: VSTART },
    { key: 'zigzag', label: 'Zigzag', group: 'Wiring', kind: bool },
    { key: 'winding', label: 'Winding', group: 'Wiring', kind: WINDING },
  ],
  Star: [
    { key: 'points', label: 'Points', group: 'Nodes', kind: count(2, 1000) },
    { key: 'nodes', label: 'Nodes per layer', group: 'Nodes', kind: count() },
    { key: 'layers', label: 'Layer scales', group: 'Nodes', kind: { k: 'floatList', min: 0.001, max: 1 } },
    { key: 'outer_diameter_m', label: 'Diameter', group: 'Size', kind: metres() },
    { key: 'inner_ratio', label: 'Inner ratio', group: 'Size', kind: ratio() },
    { key: 'start_vertex', label: 'Start vertex', group: 'Wiring', kind: count(0, 2000) },
    { key: 'winding', label: 'Winding', group: 'Wiring', kind: WINDING },
  ],
  Spinner: [
    ...layoutFields(),
    { key: 'diameter_m', label: 'Diameter', group: 'Size', kind: metres() },
    { key: 'hollow', label: 'Hollow', group: 'Size', kind: ratio(0, 0.999) },
    { key: 'arc_deg', label: 'Arc', group: 'Size', kind: degrees(1, 360) },
    { key: 'start_angle_deg', label: 'Start angle', group: 'Wiring', kind: degrees() },
    { key: 'zigzag', label: 'Zigzag', group: 'Wiring', kind: bool },
    { key: 'winding', label: 'Winding', group: 'Wiring', kind: WINDING },
  ],
  Icicles: [
    { key: 'strings', label: 'Strings', group: 'Nodes', kind: count() },
    { key: 'nodes_per_string', label: 'Nodes per string', group: 'Nodes', kind: count() },
    { key: 'drop_pattern', label: 'Drop pattern', group: 'Nodes', kind: { k: 'intList', min: 1 } },
    { key: 'width_m', label: 'Width', group: 'Size', kind: metres() },
    { key: 'max_drop_m', label: 'Max drop', group: 'Size', kind: metres() },
    { key: 'drop_path', label: 'Drop path', group: 'Wiring', kind: options('DownOnly', 'DownUp') },
  ],
  WindowFrame: [
    { key: 'top', label: 'Top nodes', group: 'Nodes', kind: count() },
    { key: 'sides', label: 'Side nodes', group: 'Nodes', kind: count() },
    { key: 'bottom', label: 'Bottom nodes', group: 'Nodes', kind: count(0) },
    { key: 'width_m', label: 'Width', group: 'Size', kind: metres() },
    { key: 'height_m', label: 'Height', group: 'Size', kind: metres() },
    { key: 'start', label: 'Start corner', group: 'Wiring', kind: CORNERS },
    { key: 'winding', label: 'Winding', group: 'Wiring', kind: WINDING },
  ],
  CandyCane: [
    { key: 'canes', label: 'Canes', group: 'Nodes', kind: count() },
    { key: 'nodes_per_cane', label: 'Nodes per cane', group: 'Nodes', kind: count() },
    { key: 'height_m', label: 'Height', group: 'Size', kind: metres() },
    { key: 'hook_ratio', label: 'Hook ratio', group: 'Size', kind: ratio() },
    { key: 'gap_m', label: 'Gap', group: 'Size', kind: metres(0) },
    { key: 'reverse_hook', label: 'Reverse hook', group: 'Wiring', kind: bool },
  ],
  Polyline: [
    { key: 'node_assignment', label: 'Nodes', group: 'Nodes', kind: { k: 'nodeAssignment' } },
    { key: 'strings', label: 'String nodes', group: 'Nodes', kind: { k: 'intList', min: 1 } },
    { key: 'corner_nodes', label: 'Corner nodes', group: 'Wiring', kind: options('None', 'Shared', 'Both') },
    { key: 'vertices', label: 'Vertices', group: 'Size', kind: { k: 'vertices' } },
  ],
  CustomGrid: [
    { key: 'width', label: 'Width', group: 'Size', kind: count(1, 100_000) },
    { key: 'height', label: 'Height', group: 'Size', kind: count(1, 100_000) },
    { key: 'depth', label: 'Depth', group: 'Size', kind: count(1, 4096) },
    { key: 'cell_size_m', label: 'Cell size', group: 'Size', kind: { k: 'vec3', unit: 'm' } },
    { key: 'cells', label: 'Cells', group: 'Nodes', kind: { k: 'summary' } },
    { key: 'strings', label: 'String nodes', group: 'Nodes', kind: { k: 'intList', min: 1 } },
  ],
  Cube: [
    { key: 'width', label: 'Width', group: 'Nodes', kind: count(1, 1000) },
    { key: 'height', label: 'Height', group: 'Nodes', kind: count(1, 1000) },
    { key: 'depth', label: 'Depth', group: 'Nodes', kind: count(1, 1000) },
    { key: 'strings', label: 'Strings', group: 'Nodes', kind: count() },
    { key: 'wiring/strand_axis', label: 'Strand axis', group: 'Wiring', kind: options('X', 'Y', 'Z') },
    { key: 'wiring/layer_axis', label: 'Layer axis', group: 'Wiring', kind: options('X', 'Y', 'Z') },
    { key: 'wiring/zigzag_strands', label: 'Zigzag strands', group: 'Wiring', kind: bool },
    { key: 'wiring/zigzag_layers', label: 'Zigzag layers', group: 'Wiring', kind: bool },
    { key: 'pitch_m', label: 'Pitch', group: 'Size', kind: { k: 'vec3', unit: 'm' } },
  ],
  Sphere: [
    { key: 'rings', label: 'Rings', group: 'Nodes', kind: count(1, 10_000) },
    { key: 'nodes', label: 'Ring nodes', group: 'Nodes', kind: { k: 'ringNodes' } },
    { key: 'diameter_m', label: 'Diameter', group: 'Size', kind: metres() },
    { key: 'start', label: 'Start', group: 'Wiring', kind: VSTART },
    { key: 'winding', label: 'Winding', group: 'Wiring', kind: WINDING },
    { key: 'zigzag', label: 'Zigzag', group: 'Wiring', kind: bool },
  ],
  PointCloud: [
    { key: 'points', label: 'Points', group: 'Nodes', kind: { k: 'summary' } },
    { key: 'strings', label: 'String nodes', group: 'Nodes', kind: { k: 'intList', min: 1 } },
  ],
  Mesh: [
    { key: 'asset', label: 'Asset', group: 'Nodes', kind: { k: 'summary' } },
    { key: 'mesh_index', label: 'Mesh index', group: 'Nodes', kind: count(0, 10_000) },
    {
      key: 'unit_scale',
      label: 'Unit scale',
      group: 'Size',
      kind: { k: 'float', unit: 'ratio', min: 0.0001, max: 1000, step: 0.01 },
    },
  ],
};

/** Fields of a model type (Wreath shares the Circle form). */
export function modelFields(type: PropModelType): readonly ModelField[] {
  return type === 'Wreath' ? MODEL_FIELDS.Circle : MODEL_FIELDS[type];
}
