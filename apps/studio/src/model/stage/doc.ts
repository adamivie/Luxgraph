/**
 * Canonical JSON of the stage part of the Document (03 §3–§12, M1e), as the
 * engine writes it (`lux-model::doc::{stage, stage_models, stage_org, canvas,
 * patch}` with their serde attributes). These are the shapes readers produce
 * after validation and the shapes command builders emit. Field names, tags
 * and optionality follow serde exactly; a drift is caught by the fixture
 * round-trip of docs/dev/M1c-frontend.md §6 (Rust writes canonical JSON of
 * every model/command, the TS readers parse all of it; TS builders' output is
 * deserialised by Rust).
 *
 * Owner: stage agent (models, org, canvases), patch agent (controllers, ports,
 * runs, `StartAddress`).
 */

import { type EntityId, type Json, type Quat, type Vec2, type Vec3 } from '../json';

// ------------------------------------------------------------------ basics

/** `Transform3` (03 §3.1). Missing fields take the serde defaults (identity). */
export interface Transform3 {
  readonly translation: Vec3;
  readonly rotation: Quat;
  readonly scale: Vec3;
}

/** `EmitterId`: externally tagged (`{"Prop": id}`; fixtures are M3). */
export type EmitterId = { readonly Prop: EntityId } | { readonly Fixture: EntityId };

/** A half-open node range (serde of `Range<u32>`). */
export interface NodeRange {
  readonly start: number;
  readonly end: number;
}

/** `NodeRangeSet` (serde transparent). */
export type NodeRangeSet = readonly NodeRange[];

export type Spacing = 'Centers' | 'Endpoints';
export type Corner = 'BottomLeft' | 'BottomRight' | 'TopLeft' | 'TopRight';
export type Orientation = 'Horizontal' | 'Vertical';
export type Winding = 'Ccw' | 'Cw';
export type VerticalStart = 'Bottom' | 'Top';

export interface WhiteSpec {
  readonly cct_k: number | null;
  readonly xy: Vec2 | null;
}

/** `ColorModel` (externally tagged). */
export type ColorModel =
  | 'Rgb'
  | { readonly Rgbw: { readonly white: WhiteSpec } }
  | { readonly Single: { readonly color: Vec3 } };

// ------------------------------------------------------------------ models (03 §5)

export interface StringLayout {
  readonly strings: number;
  readonly nodes_per_string: number;
  readonly strands_per_string: number;
}

export interface LineParams {
  readonly nodes: number;
  readonly strings: number;
  readonly length_m: number;
  readonly spacing: Spacing;
}

export interface MatrixWiring {
  readonly w: number;
  readonly h: number;
  readonly orientation: Orientation;
  readonly start: Corner;
  readonly zigzag: boolean;
}

export interface PanelTiling {
  readonly panels_x: number;
  readonly panels_y: number;
  readonly panel: MatrixWiring;
  readonly chain: MatrixWiring;
  readonly per_panel_rotation?: readonly number[] | null;
}

export interface MatrixParams {
  readonly layout: StringLayout;
  readonly orientation: Orientation;
  readonly start: Corner;
  readonly zigzag: boolean;
  readonly size_m: Vec2 | null;
  readonly pitch_m: Vec2 | null;
  readonly panels?: PanelTiling;
}

export interface ArcParams {
  readonly arches: number;
  readonly nodes_per_arch: number;
  readonly arc_deg: number;
  readonly width_m: number;
  readonly height_m: number;
  readonly gap_m: number;
  readonly spacing: Spacing;
  readonly layers: number;
}

export interface CircleParams {
  readonly rings: readonly number[];
  readonly outer_diameter_m: number;
  readonly inner_ratio: number;
  readonly start_angle_deg: number;
  readonly winding: Winding;
  readonly inside_out: boolean;
  readonly spacing: Spacing;
}

export type TreeKind = 'Round360' | 'Flat' | 'Ribbon';

export interface TreeParams {
  readonly layout: StringLayout;
  readonly kind: TreeKind;
  readonly height_m: number;
  readonly base_diameter_m: number;
  readonly top_ratio: number;
  readonly degrees: number;
  readonly rotation_deg: number;
  readonly spiral_turns: number;
  readonly start: VerticalStart;
  readonly zigzag: boolean;
  readonly winding: Winding;
}

export interface StarParams {
  readonly points: number;
  readonly nodes: number;
  readonly layers: readonly number[];
  readonly layer_nodes: readonly number[] | null;
  readonly outer_diameter_m: number;
  readonly inner_ratio: number;
  readonly start_vertex: number;
  readonly winding: Winding;
}

export interface SpinnerParams {
  readonly layout: StringLayout;
  readonly diameter_m: number;
  readonly hollow: number;
  readonly arc_deg: number;
  readonly start_angle_deg: number;
  readonly zigzag: boolean;
  readonly winding: Winding;
}

export type DropPath = 'DownUp' | 'DownOnly';

export interface IciclesParams {
  readonly strings: number;
  readonly nodes_per_string: number;
  readonly drop_pattern: readonly number[];
  readonly width_m: number;
  readonly max_drop_m: number;
  readonly drop_path: DropPath;
  readonly drop_spacing_m: number | null;
}

export interface WindowFrameParams {
  readonly top: number;
  readonly sides: number;
  readonly bottom: number;
  readonly width_m: number;
  readonly height_m: number;
  readonly start: Corner;
  readonly winding: Winding;
}

export interface CandyCaneParams {
  readonly canes: number;
  readonly nodes_per_cane: number;
  readonly height_m: number;
  readonly hook_ratio: number;
  readonly reverse_hook: boolean;
  readonly gap_m: number;
}

export interface PolyVertex {
  readonly p: Vec3;
  readonly handle_in: Vec3 | null;
  readonly handle_out: Vec3 | null;
  readonly break_after: boolean;
}

export type NodeAssignment =
  | { readonly Total: { readonly nodes: number } }
  | { readonly PerSegment: { readonly nodes: readonly number[] } }
  | { readonly Pitch: { readonly pitch_m: number } };

export type CornerMode = 'Shared' | 'None' | 'Both';

export interface PolylineParams {
  readonly vertices: readonly PolyVertex[];
  readonly node_assignment: NodeAssignment;
  readonly corner_nodes: CornerMode;
  readonly strings: readonly number[];
}

export interface GridCell {
  readonly x: number;
  readonly y: number;
  readonly z: number;
  readonly node: number;
}

export type GridCells = { readonly Dense: readonly number[] } | { readonly Sparse: readonly GridCell[] };

export interface CustomGridParams {
  readonly width: number;
  readonly height: number;
  readonly depth: number;
  readonly cells: GridCells;
  readonly cell_size_m: Vec3;
  readonly node_count: number | null;
  readonly strings: readonly number[];
  readonly strand_hint: readonly number[] | null;
}

export type Axis = 'X' | 'Y' | 'Z';

export interface CubeWiring {
  readonly strand_axis: Axis;
  readonly layer_axis: Axis;
  readonly start: { readonly x_max: boolean; readonly y_max: boolean; readonly z_max: boolean };
  readonly zigzag_strands: boolean;
  readonly zigzag_layers: boolean;
}

export interface CubeParams {
  readonly width: number;
  readonly height: number;
  readonly depth: number;
  readonly strings: number;
  readonly wiring: CubeWiring;
  readonly pitch_m: Vec3;
}

export type RingNodes = { readonly Constant: number } | { readonly PerRing: readonly number[] };

export interface SphereParams {
  readonly rings: number;
  readonly nodes: RingNodes;
  readonly diameter_m: number;
  readonly start: VerticalStart;
  readonly winding: Winding;
  readonly zigzag: boolean;
}

export type PointData = { readonly Inline: readonly (Vec3 | null)[] } | { readonly Asset: EntityId };
export type PointNative =
  | 'Index'
  | { readonly ProjectFront: { readonly cell_m: number } }
  | { readonly Explicit: readonly Vec2[] };
export type PointProvenance = 'Manual' | 'Csv' | { readonly Scan: { readonly scan_id: string } };

export interface PointCloudParams {
  readonly points: PointData;
  readonly normals: readonly Vec3[] | null;
  readonly strands: readonly number[] | null;
  readonly strings: readonly number[];
  readonly native: PointNative;
  readonly provenance: PointProvenance;
}

export type VertexOrder =
  | 'FileOrder'
  | { readonly Path: readonly number[] }
  | { readonly NearestNeighbourChain: { readonly start: number } };

export interface MeshPropParams {
  readonly asset: EntityId;
  readonly mesh_index: number;
  readonly mode: { readonly Vertices: { readonly order: VertexOrder } };
  readonly unit_scale: number;
}

/** `PropModel` (internally tagged by `type`). */
export type PropModel =
  | ({ readonly type: 'Line' } & LineParams)
  | ({ readonly type: 'Matrix' } & MatrixParams)
  | ({ readonly type: 'Arches' } & ArcParams)
  | ({ readonly type: 'Circle' } & CircleParams)
  | ({ readonly type: 'Tree' } & TreeParams)
  | ({ readonly type: 'Star' } & StarParams)
  | ({ readonly type: 'Spinner' } & SpinnerParams)
  | ({ readonly type: 'Icicles' } & IciclesParams)
  | ({ readonly type: 'Wreath' } & CircleParams)
  | ({ readonly type: 'WindowFrame' } & WindowFrameParams)
  | ({ readonly type: 'CandyCane' } & CandyCaneParams)
  | ({ readonly type: 'Polyline' } & PolylineParams)
  | ({ readonly type: 'CustomGrid' } & CustomGridParams)
  | ({ readonly type: 'Cube' } & CubeParams)
  | ({ readonly type: 'Sphere' } & SphereParams)
  | ({ readonly type: 'PointCloud' } & PointCloudParams)
  | ({ readonly type: 'Mesh' } & MeshPropParams);

export type PropModelType = PropModel['type'];

/** Every M1 model type, in the order the place-prop browser lists them. */
export const PROP_MODEL_TYPES: readonly PropModelType[] = [
  'Line',
  'Matrix',
  'Arches',
  'Circle',
  'Wreath',
  'Tree',
  'Star',
  'Spinner',
  'Icicles',
  'WindowFrame',
  'CandyCane',
  'Polyline',
  'CustomGrid',
  'Cube',
  'Sphere',
  'PointCloud',
  'Mesh',
];

// ------------------------------------------------------------------ buffer styles (03 §8)

export type BufferBase = 'native' | 'front' | 'top' | 'side' | 'single';
export type BufferTransform = 'none' | 'rotate90' | 'rotate180' | 'rotate270' | 'flip_h' | 'flip_v';
export type CellSize =
  | { readonly kind: 'auto' }
  | { readonly kind: 'metres'; readonly m: number }
  | { readonly kind: 'grid'; readonly w: number; readonly h: number };

export interface BufferStyle {
  readonly base: BufferBase;
  readonly transform: BufferTransform;
  readonly cell: CellSize;
}

// ------------------------------------------------------------------ props (03 §4)

export interface Prop {
  readonly id: EntityId;
  readonly name: string;
  readonly model: PropModel;
  readonly transform: Transform3;
  readonly parent: EntityId | null;
  readonly color_model: ColorModel;
  readonly lights_per_node: number;
  readonly reverse: boolean;
  readonly hidden_nodes: NodeRangeSet;
  readonly tags: readonly string[];
  readonly enabled: boolean;
  readonly notes: string;
  readonly locked: boolean;
  readonly buffer_style: BufferStyle | null;
}

// ------------------------------------------------------------------ organisation (03 §6)

export interface Assembly {
  readonly id: EntityId;
  readonly name: string;
  readonly parent: EntityId | null;
  readonly transform: Transform3;
  readonly locked: boolean;
}

export type GroupMember =
  | { readonly kind: 'emitter'; readonly id: EmitterId }
  | { readonly kind: 'sub_prop'; readonly prop: EntityId; readonly sub: EntityId }
  | { readonly kind: 'group'; readonly id: EntityId };

export type GroupBufferStyle =
  | { readonly kind: 'default' }
  | { readonly kind: 'style'; readonly style: BufferStyle }
  | { readonly kind: 'horizontal_per_member' }
  | { readonly kind: 'vertical_per_member' };

export interface Group {
  readonly id: EntityId;
  readonly name: string;
  readonly members: readonly GroupMember[];
  readonly buffer: GroupBufferStyle;
  readonly tags: readonly string[];
}

export type SubPropNodes =
  | { readonly kind: 'ranges'; readonly nodes: NodeRangeSet }
  | { readonly kind: 'strands'; readonly strands: readonly number[] }
  | { readonly kind: 'strings'; readonly strings: readonly number[] };

export type SubPropBuffer =
  | { readonly kind: 'parent_crop' }
  | { readonly kind: 'line' }
  | { readonly kind: 'style'; readonly style: BufferStyle };

export interface SubProp {
  readonly id: EntityId;
  readonly prop: EntityId;
  readonly name: string;
  readonly nodes: SubPropNodes;
  readonly buffer: SubPropBuffer;
}

export type SceneryKindSpec =
  | { readonly kind: 'image'; readonly asset: EntityId; readonly size_m: Vec2 }
  | { readonly kind: 'mesh'; readonly asset: EntityId }
  | { readonly kind: 'box'; readonly size_m: Vec3; readonly color: Vec3 };

export interface Scenery {
  readonly id: EntityId;
  readonly name: string;
  readonly kind: SceneryKindSpec;
  readonly transform: Transform3;
  readonly parent: EntityId | null;
  readonly opacity: number;
  readonly locked: boolean;
}

export interface CameraSpec {
  readonly eye: Vec3;
  readonly target: Vec3;
  readonly up: Vec3;
  /** Perspective field of view; `null` = orthographic. */
  readonly fov_deg: number | null;
  readonly ortho_half_height_m: number;
}

/** A shared camera bookmark (03 §6.6 `View`, 07 §10.4). */
export interface View {
  readonly id: EntityId;
  readonly name: string;
  readonly camera: CameraSpec;
  readonly hidden: readonly EmitterId[];
}

export type DisplayUnits = 'metric' | 'imperial';

// ------------------------------------------------------------------ canvases (03 §10)

export interface ViewBasis {
  readonly origin: Vec3;
  readonly u: Vec3;
  readonly v: Vec3;
}

export type CanvasProjection =
  | { readonly kind: 'planar'; readonly basis: ViewBasis }
  | { readonly kind: 'perspective'; readonly eye: Vec3; readonly target: Vec3; readonly up: Vec3; readonly fov_deg: number }
  | { readonly kind: 'cylindrical'; readonly origin: Vec3; readonly axis: Vec3; readonly zero: Vec3 }
  | { readonly kind: 'spherical'; readonly center: Vec3; readonly mapping: 'equirect' | 'octahedral' }
  | { readonly kind: 'polar'; readonly basis: ViewBasis }
  | {
      readonly kind: 'custom';
      readonly source:
        | { readonly kind: 'native_buffer' }
        | { readonly kind: 'explicit'; readonly [field: string]: Json };
    };

export type CanvasBounds =
  | { readonly kind: 'fit'; readonly margin: number }
  | { readonly kind: 'fixed'; readonly min: Vec2; readonly max: Vec2 };

export type CanvasResolution =
  | { readonly kind: 'auto'; readonly max: number }
  | { readonly kind: 'fixed'; readonly w: number; readonly h: number };

export type AspectPolicy = 'fit' | 'stretch' | 'fill';

export type ProjFilter =
  | { readonly kind: 'nearest' }
  | { readonly kind: 'bilinear' }
  | { readonly kind: 'area'; readonly taps: number };

export type FootprintMode = { readonly kind: 'knn' } | { readonly kind: 'fixed'; readonly r: number };
export type EdgeMode = 'clamp' | 'repeat' | 'transparent';

export interface Canvas {
  readonly id: EntityId;
  readonly name: string;
  /** Selection AST (`SelectionExpr` JSON; edited as text via `stage.selection.resolve`). */
  readonly members: Json;
  readonly projection: CanvasProjection;
  readonly bounds: CanvasBounds;
  readonly resolution: CanvasResolution;
  readonly aspect: AspectPolicy;
  readonly filter: ProjFilter | null;
  readonly footprint: FootprintMode;
  readonly edge: EdgeMode;
}

// ------------------------------------------------------------------ controllers and ports (03 §12, 09 C.2)

export type StartAddress =
  | { readonly kind: 'auto' }
  | { readonly kind: 'pin'; readonly universe: number; readonly channel: number };

export type PortRun =
  | {
      readonly String: {
        readonly emitter: EmitterId;
        readonly string: number;
        readonly nodes: NodeRange | null;
        readonly mirror: boolean;
        readonly start?: StartAddress;
      };
    }
  | { readonly Gap: { readonly nodes: number } };

export type PortKind = 'Pixel' | 'Dmx' | 'Virtual';

/** `lux-ic::ColorOrder`: a unit variant name (`"Grb"`) or `{"Custom": [emitter, …]}` (RGBW orders). */
export type ColorOrderJson = string | { readonly Custom: readonly Json[] };

export type PortAddressing =
  | 'Sequential'
  | 'PortNative'
  | { readonly Absolute: { readonly universe: number; readonly start_channel: number } };

export interface Port {
  readonly index: number;
  readonly kind: PortKind;
  readonly addressing: PortAddressing;
  readonly ic: string | null;
  /** Colour order override of the IC default (`lux-ic::ColorOrder`; `null` = IC default). */
  readonly color_order: ColorOrderJson | null;
  readonly null_pixels_start: number;
  readonly null_pixels_end: number;
  readonly reverse: boolean;
  /** 04 `Grouping` JSON (shape owned by 04). */
  readonly grouping: Json;
  /** 04 `PortOutput` JSON: colour profile, curves, power model (shape owned by 04). */
  readonly output: Json;
  readonly max_pixels: number | null;
  readonly runs: readonly PortRun[];
}

export type Transport = { readonly Udp: { readonly ip: string; readonly port: number | null } } | 'Virtual';

export interface Controller {
  readonly id: EntityId;
  readonly name: string;
  readonly transport: Transport;
  /** 04 `ControllerOutput` JSON (protocol, layout incl. `split_pixels`/`port_alignment`). */
  readonly output: Json;
  readonly ports: readonly Port[];
  readonly enabled: boolean;
  readonly tags: readonly string[];
  readonly vendor: Json;
}

// ------------------------------------------------------------------ stage root

export interface StageSettings {
  readonly max_pixels: number;
  readonly floor_y: number;
  readonly display_units: DisplayUnits;
  readonly default_canvas: EntityId | null;
  readonly default_projection_filter: ProjFilter;
  readonly knn_k: number;
}

export interface NamedSelection {
  readonly id: EntityId;
  readonly name: string;
  readonly expr: Json;
}

export interface StageDoc {
  readonly settings: StageSettings;
  readonly props: Readonly<Record<EntityId, Prop>>;
  readonly emitter_order: readonly EmitterId[];
  readonly selections: Readonly<Record<EntityId, NamedSelection>>;
  readonly controllers: Readonly<Record<EntityId, Controller>>;
  readonly controller_order: readonly EntityId[];
  readonly assemblies: Readonly<Record<EntityId, Assembly>>;
  readonly groups: Readonly<Record<EntityId, Group>>;
  readonly subprops: Readonly<Record<EntityId, SubProp>>;
  readonly canvases: Readonly<Record<EntityId, Canvas>>;
  readonly canvas_order: readonly EntityId[];
  readonly scenery: Readonly<Record<EntityId, Scenery>>;
  readonly views: Readonly<Record<EntityId, View>>;
}
