/**
 * Renderer backend contract (docs/dev/M1c-frontend.md §3.2). One scene
 * description, two implementations (WebGPU, WebGL2) with the same passes:
 *
 * 1. colour upload: decoded bytes → storage buffer (WebGPU) / `RGB8` texture
 *    2048 × ⌈N/2048⌉ (WebGL2), `texSubImage2D`/`writeBuffer` only, no JS
 *    per-pixel loop (07 §5.4);
 * 2. bulb pass: instanced camera-facing quads via vertex pulling (positions
 *    from the geometry buffer, instance i → pixel `first + i·d`, area × d for
 *    decimation, per-emitter predicted transform for drags), soft disc with a
 *    hot core, additive blend into an `RGBA16F` target (07 §10.2);
 * 3. bloom (mip chain 4–5 levels at ¼/½ res) + AgX tonemap + sRGB out;
 * 4. overlays (grid, selection/hover outlines, wiring polyline, walk marker,
 *    gizmo) in display space;
 * 5. optional ¼-res blurred copy for glass panels (VD-7).
 *
 * Owner: stage agent.
 */

import { type CameraMatrices } from '../camera';
import { type PixelGeometry } from '../lxpg';
import {
  type ColourMode,
  type OverlayLayer,
  type RendererBackendKind,
  type ViewportQuality,
  type ViewportTheme,
} from '../protocol';

export interface ColourFrame {
  readonly format: 'rgb8' | 'rgb565' | 'rgbw8' | 'rgb16f';
  readonly first: number;
  readonly count: number;
  readonly decimate: number;
  readonly data: Uint8Array;
}

export interface FrameParams {
  readonly camera: CameraMatrices;
  readonly colour: ColourMode;
  readonly exposure: number;
  readonly showUnlit: boolean;
  readonly bulbScale: number;
  readonly width: number;
  readonly height: number;
}

export interface PickResult {
  readonly pixel: number | null;
  readonly emitter: number | null;
}

export interface RendererBackend {
  readonly kind: RendererBackendKind;
  readonly setTheme: (theme: ViewportTheme) => void;
  readonly setQuality: (quality: ViewportQuality) => void;
  /** Diagnostics probe (protocol `probe`); backends without it ignore the message. */
  readonly setProbe?: (probe: 'vertex' | null) => void;
  /** Uploads geometry once per (topo, geom); keeps a CPU copy for context-loss restore. */
  readonly setGeometry: (geometry: PixelGeometry) => void;
  readonly uploadColours: (frame: ColourFrame) => void;
  readonly setEmitterTransform: (emitter: number, mat4: Float32Array | null) => void;
  readonly setOverlay: (
    layer: OverlayLayer,
    ranges: Uint32Array,
    color: readonly [number, number, number] | null,
  ) => void;
  readonly render: (params: FrameParams) => void;
  /** GPU ID-buffer pick (resolves 1–2 frames later). */
  readonly pick: (x: number, y: number) => Promise<PickResult>;
  readonly resize: (width: number, height: number, dpr: number) => void;
  /** Last measured GPU time in ms (timestamp queries / `EXT_disjoint_timer_query_webgl2`), if available. */
  readonly gpuTimeMs: () => number | null;
  /**
   * GPU times of the frames measured since the last call, ms, oldest first (empty without
   * timer queries; not every frame is measured while results are outstanding). The GPU perf
   * spec budgets their distribution (docs/dev/PERF.md).
   */
  readonly takeGpuSamplesMs?: () => number[];
  /** The same frames split by phase (bulbs, bloom, composite + overlays), where measured. */
  readonly takeGpuPhaseSamplesMs?: () => {
    readonly bulbs: number[];
    readonly bloom: number[];
    readonly composite: number[];
  };
  /** Bulb-pass draws since the last call, by primitive (point sprites or the quad fallback). */
  readonly takeBulbDraws?: () => {
    readonly points: number;
    readonly quads: number;
    readonly attrPos: number;
    readonly attrCol: number;
  };
  readonly dispose: () => void;
}

export type BackendFactory = (canvas: OffscreenCanvas | HTMLCanvasElement) => Promise<RendererBackend>;
