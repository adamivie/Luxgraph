/**
 * Wire shapes of the engine API additions M1c needs (docs/dev/M1c-frontend.md
 * §5, items B1–B10), written here verbatim from that table so the editors can
 * be built against them before the backend agent lands the Rust side.
 *
 * Migration rule (backend agent): when a type is generated into
 * `src/gen/proto.ts` (`LUX_UPDATE_GEN=1 cargo test -p lux-api --test
 * generated`), delete it here and re-export the generated one from
 * `@/gen/proto` in `src/model/index.ts` under the same name. Consumers import from
 * `@/model` only, so nothing else changes. `tsc` flags any shape drift.
 *
 * Owner: backend agent.
 */

import { type AddrPartInfo, type ApplyResult, type IdentifyTarget, type TestPattern } from '@/gen/proto';

import { type EntityId, type Json, type Vec2, type Vec3 } from './json';

// ---- B1 `stage.emitters` (read) ------------------------------------------------------------

export interface StageEmittersParams {
  /** Expected topology version (`Conflict` if different). */
  readonly topo?: number;
}

export interface StageEmitterInfo {
  /** Dense emitter index (= LXPG emitter index). */
  readonly index: number;
  readonly kind: 'prop' | 'fixture';
  /** The prop id for `kind = "prop"`. */
  readonly prop: EntityId | null;
  readonly first: number;
  readonly len: number;
  /** Wire nodes incl. hidden. */
  readonly node_count: number;
  readonly strand_first: number;
  readonly strand_count: number;
  /** Native buffer `[w, h]`. */
  readonly native: Vec2;
  readonly bounds_min: Vec3;
  readonly bounds_max: Vec3;
}

export interface StageEmittersResult {
  readonly epoch: number;
  readonly topo_version: number;
  readonly geom_version: number;
  readonly emitters: readonly StageEmitterInfo[];
}

// ---- B2 LXPG extension (`stage.pixel_geometry` / GET /api/v1/stage/pixel-geometry) ----------

/** Additional `PixelGeometryParams` field: canvas whose uv the `uv` section carries. */
export interface PixelGeometryCanvasParam {
  readonly canvas?: EntityId;
}

// ---- B3 `stage.selection.resolve` (read) ---------------------------------------------------

export type SelectionResolveParams =
  { readonly text: string; readonly ranges_limit?: number } | { readonly expr: Json; readonly ranges_limit?: number };

export type SelectionResolveResult =
  | {
      readonly ok: true;
      /** Canonical text (03 `render_selection`). */
      readonly canonical: string;
      /** The parsed AST, ready to be written into the Document. */
      readonly expr: Json;
      readonly count: number;
      readonly emitters: number;
      /** Matching pixels as half-open `[first, end)` PixelTable ranges, ascending. */
      readonly ranges: readonly (readonly [number, number])[];
      /** `ranges` was cut at `ranges_limit` (default 4096). */
      readonly truncated: boolean;
      /** The expression contains dynamic atoms (globs, tags, regions; 03 Q12). */
      readonly dynamic: boolean;
      readonly epoch: number;
    }
  | {
      readonly ok: false;
      readonly error: { readonly offset: number; readonly len: number; readonly message: string };
    };

// ---- B4 `stage.canvases` (read) ------------------------------------------------------------

export interface CanvasInfo {
  readonly id: EntityId;
  readonly slot: number;
  /** `CanvasProjection.kind`. */
  readonly projection: string;
  /** Compiled texture size `[w, h]`. */
  readonly resolution: Vec2;
  /** Resolved projection-space bounds `[min, max]` (after aspect and periodic handling). */
  readonly bounds: readonly [Vec2, Vec2];
  /** Step-3 fit bounds (what `FitCanvasToMembers` freezes). */
  readonly fit_bounds: readonly [Vec2, Vec2];
  readonly members: number;
  /** Members whose projection is invalid (uv NaN). */
  readonly invalid: number;
}

export interface StageCanvasesResult {
  readonly epoch: number;
  readonly canvases: readonly CanvasInfo[];
}

// ---- B5 `stage.buffer_map` (read, bytes: LXBM) ---------------------------------------------

export type BufferMapTarget =
  { readonly prop: EntityId } | { readonly group: EntityId } | { readonly subprop: EntityId };

export interface BufferMapParams {
  readonly target: BufferMapTarget;
  /** `BufferStyle` JSON to preview (absent = the target's effective style). */
  readonly style?: Json;
}

// ---- B6 `output.test_pattern` target -------------------------------------------------------

/** `TestPatternParams` plus the prop target (walk pixels over one prop's wire order). */
export interface TestPatternParamsM1c {
  readonly controller?: EntityId | null;
  readonly port?: number | null;
  /** Restrict the overlay to this prop's runs; `single_node.k` then counts the prop's wire nodes. */
  readonly target?: IdentifyTarget | null;
  readonly pattern?: TestPattern | null;
  readonly on: boolean;
  readonly confirm?: string | null;
  readonly level?: number | null;
}

// ---- B7 colour-order wizard ----------------------------------------------------------------

export interface WireByteParams {
  readonly controller: EntityId;
  readonly port: number;
  /** Wire byte of pixel 1 to light (0-based; 0..=3). */
  readonly byte: number;
  readonly on: boolean;
}

export type SeenColor = 'red' | 'green' | 'blue' | 'white' | 'nothing';

export interface ColorOrderApplyParams {
  readonly controller: EntityId;
  readonly port: number;
  /** One answer per wire byte, in wire order. */
  readonly answers: readonly SeenColor[];
  readonly seq: number;
}

export type ColorOrderApplyResult = ApplyResult;

// ---- B8 `patch.summary {detail: true}` -----------------------------------------------------

export interface PatchSummaryDetailParams {
  readonly controller?: EntityId | null;
  readonly detail?: boolean;
}

export type RunStatus = 'ok' | 'overlaps' | 'truncated' | 'duplicate' | 'disabled';

export interface RunSummaryInfo {
  readonly index: number;
  readonly kind: 'string' | 'gap';
  readonly prop: EntityId | null;
  readonly prop_name: string | null;
  readonly string: number | null;
  readonly nodes: number;
  readonly first: AddrPartInfo | null;
  readonly last: AddrPartInfo | null;
  readonly byte_first: number | null;
  readonly byte_last: number | null;
  readonly start:
    { readonly kind: 'auto' } | { readonly kind: 'pin'; readonly universe: number; readonly channel: number };
  readonly status: RunStatus;
}

export interface UniverseSpanInfo {
  readonly first_channel: number;
  readonly len: number;
  readonly prop: EntityId | null;
  readonly first_pixel: number;
  readonly conflict: boolean;
}

// ---- B9 show lock --------------------------------------------------------------------------

export interface SysConfigSetParams {
  readonly show_lock?: boolean;
}

export interface ShowLockInfo {
  /** Client id that engaged the lock. */
  readonly by: number;
  readonly name: string;
  readonly since_ms: number;
}

// ---- B10 clip slots ------------------------------------------------------------------------

export interface ClipLaunchParams {
  readonly track: EntityId;
  readonly slot: number;
}

export interface ClipStopParams {
  /** Absent = stop all tracks. */
  readonly track?: EntityId;
}

export interface TrackClipState {
  readonly track: EntityId;
  readonly playing: number | null;
  readonly queued: number | null;
}

export interface ClipsStateMsg {
  readonly epoch: number;
  readonly tracks: readonly TrackClipState[];
}

// ---- D1 `meters` topic (owned by the M1d mixer work; consumed by Perform) -----------------

export interface MeterLevels {
  /** Mean luminance 0…1 (no cap; values above 1 indicate HDR content before output). */
  readonly mean: number;
  readonly peak: number;
  /** Average colour as linear RGB 0…1. */
  readonly color: readonly [number, number, number];
}

export interface MeterStrip {
  /** Doc path of the strip (`mixer.tracks.<id>`, `mixer.buses.<id>`). */
  readonly path: string;
  readonly levels: MeterLevels;
}

export interface MetersMsg {
  readonly epoch: number;
  readonly strips: readonly MeterStrip[];
  readonly master_pre: MeterLevels;
  readonly master_post: MeterLevels;
}
