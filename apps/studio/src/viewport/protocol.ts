/**
 * Messages between the main thread and a viewport worker (07 §10.1, adapted
 * for the custom renderer of docs/dev/M1c-frontend.md §3). Large data always
 * travels as transferred `ArrayBuffer`s; nothing is structured-cloned per
 * frame. Pointer input is forwarded raw so orbit/pan/zoom run in the worker
 * at display rate even when the main thread is busy.
 *
 * Owner: stage agent.
 */

import { type PixelFormatName } from '@/preview';

import { type CameraState, type ViewKind } from './camera';

export type RendererBackendKind = 'webgpu' | 'webgl2';

/** Colours the worker draws with, resolved from design tokens on the main thread (workers never import `@/design`). */
export interface ViewportTheme {
  readonly background: readonly [number, number, number];
  readonly gridMinor: readonly [number, number, number, number];
  readonly gridMajor: readonly [number, number, number, number];
  readonly selection: readonly [number, number, number];
  readonly hover: readonly [number, number, number];
  readonly unlitBulb: readonly [number, number, number];
  readonly wireIn: readonly [number, number, number];
  readonly wireEnd: readonly [number, number, number];
  readonly offline: readonly [number, number, number];
  readonly degraded: readonly [number, number, number];
}

export interface ViewportQuality {
  readonly bloom: boolean;
  readonly bloomScale: 0.25 | 0.5;
  readonly bloomLevels: 4 | 5;
  readonly msaa: 0 | 4;
  /** Point budget per tier (07 §5.5): tier3 2 M, tier2 1 M, tier1 300 k, tier0 100 k. */
  readonly maxPoints: number;
}

export interface ViewportInit {
  /** Transferred `OffscreenCanvas` (worker) or the element itself (main-thread fallback). */
  readonly canvas: OffscreenCanvas | HTMLCanvasElement;
  readonly backend: RendererBackendKind;
  readonly dpr: number;
  readonly width: number;
  readonly height: number;
  readonly quality: ViewportQuality;
  readonly theme: ViewportTheme;
  readonly camera: CameraState;
  /** Render the ¼-res pre-blurred copy for glass over the viewport (07 §7.2, VD-7). */
  readonly glassCopy: boolean;
}

export interface EmitterInfoMsg {
  readonly first: number;
  readonly len: number;
  readonly bulbM: number;
  readonly kind: number;
}

export type OverlayLayer = 'selection' | 'hover' | 'gizmo' | 'wiring' | 'labels' | 'health' | 'canvasBounds' | 'walk';

/** A pointer/wheel event in canvas CSS pixels (07 §10.1 `PointerLikeEvent`). */
export interface PointerLike {
  readonly type: 'down' | 'move' | 'up' | 'wheel' | 'leave';
  readonly x: number;
  readonly y: number;
  readonly buttons: number;
  readonly shift: boolean;
  readonly alt: boolean;
  readonly ctrl: boolean;
  readonly deltaY: number;
}

export type ColourMode = 'design' | 'output' | 'wire';

export type MainToViewport =
  | { readonly t: 'init'; readonly init: ViewportInit }
  | {
      readonly t: 'geometry';
      readonly topo: bigint;
      readonly geom: bigint;
      /** The LXPG blob itself (parsed zero-copy in the worker). */
      readonly lxpg: ArrayBuffer;
    }
  | {
      readonly t: 'pixels';
      readonly epoch: number;
      readonly format: PixelFormatName;
      readonly first: number;
      readonly count: number;
      readonly decimate: number;
      readonly data: ArrayBuffer;
      readonly stale: boolean;
      /**
       * When the frame's decode began, `performance.timeOrigin + performance.now()` ms (perf
       * telemetry: decode → draw; absent outside the perf harness).
       */
      readonly decodeStartedAt?: number;
    }
  | { readonly t: 'camera'; readonly cam: CameraState; readonly animateMs: number }
  | { readonly t: 'view'; readonly kind: ViewKind }
  | { readonly t: 'frame'; readonly what: 'all' | 'selection' }
  | { readonly t: 'input'; readonly ev: PointerLike }
  | {
      readonly t: 'overlay';
      readonly layer: OverlayLayer;
      readonly ranges: Uint32Array;
      readonly color?: readonly [number, number, number];
    }
  | { readonly t: 'emitterTransform'; readonly emitter: number; readonly mat4: Float32Array }
  | { readonly t: 'clearEmitterTransforms' }
  | {
      readonly t: 'mode';
      readonly colour: ColourMode;
      readonly exposure: number;
      readonly showUnlit: boolean;
      readonly bulbScale: number;
      readonly showScenery: boolean;
    }
  | { readonly t: 'quality'; readonly quality: ViewportQuality }
  /**
   * Diagnostics (the GPU perf page only): `vertex` draws every bulb as a 1-pixel sprite, so the
   * bulb pass costs its vertex work and primitive setup without its fragments.
   */
  | { readonly t: 'probe'; readonly probe: 'vertex' | null }
  | { readonly t: 'resize'; readonly width: number; readonly height: number; readonly dpr: number }
  | { readonly t: 'pick'; readonly id: number; readonly x: number; readonly y: number }
  | {
      readonly t: 'pickRect';
      readonly id: number;
      readonly x0: number;
      readonly y0: number;
      readonly x1: number;
      readonly y1: number;
    }
  | { readonly t: 'dispose' };

export interface ViewportStats {
  readonly fps: number;
  readonly gpuMs: number | null;
  readonly cpuMs: number;
  readonly uploadMs: number;
  readonly points: number;
  readonly framesDropped: number;
  /**
   * Draw-to-draw intervals of this window, ms (one per drawn frame after the
   * first): the frame-time distribution the GPU perf spec records
   * (docs/dev/PERF.md). Bounded by the draws in one window.
   */
  readonly frameIntervalsMs: readonly number[];
  /** Colour frames that arrived in this window (drawn, superseded or still pending). */
  readonly framesReceived: number;
  /**
   * Per drawn colour frame of this window: ms from its arrival in the viewport to
   * the draw that uploaded it (the GPU perf spec's present latency).
   */
  readonly presentLatencyMs: readonly number[];
  /**
   * Per colour frame superseded by a newer one before it was drawn: its age at
   * that moment, ms. A frame superseded within one display frame was coalesced;
   * an older one waited for a draw that did not come.
   */
  readonly supersededAgesMs: readonly number[];
  /**
   * Per frame callback of this window that drew: its whole duration, ms (colour upload,
   * camera, draw submission — the viewport worker's own CPU work for the frame).
   */
  readonly frameWorkMs: readonly number[];
  /** GPU time of the frames measured in this window, ms (empty without timer queries). */
  readonly gpuFrameMs: readonly number[];
  /**
   * Per drawn frame that carried `decodeStartedAt`: decode start → its arrival in the viewport,
   * plus the frame callback that drew it, ms. The wait between arrival and that callback (the
   * display's next frame) is excluded: it is in `presentLatencyMs`.
   */
  readonly decodeToDrawMs: readonly number[];
  /** `gpuFrameMs` split by phase where the backend measures it (WebGL2), ms. */
  readonly gpuPhaseMs: {
    readonly bulbs: readonly number[];
    readonly bloom: readonly number[];
    readonly composite: readonly number[];
  };
  /** Bulb-pass draws in this window by primitive (point sprites or the quad fallback; WebGL2). */
  readonly bulbDraws: {
    readonly points: number;
    readonly quads: number;
    readonly attrPos: number;
    readonly attrCol: number;
  };
}

export type ViewportToMain =
  | { readonly t: 'ready'; readonly backend: RendererBackendKind }
  | { readonly t: 'camera'; readonly cam: CameraState }
  | { readonly t: 'picked'; readonly id: number; readonly pixel: number | null; readonly emitter: number | null }
  | { readonly t: 'pickedRect'; readonly id: number; readonly emitters: Uint32Array }
  | { readonly t: 'hover'; readonly pixel: number | null; readonly emitter: number | null }
  | { readonly t: 'stats'; readonly stats: ViewportStats }
  /** ¼-res blurred viewport copy for glass panels (≤ 30 Hz). */
  | { readonly t: 'glassCopy'; readonly bitmap: ImageBitmap }
  | { readonly t: 'contextLost'; readonly restoring: boolean }
  /** A `pixels` buffer is consumed: hand it back to the decode worker's pool (07 §5.4). */
  | { readonly t: 'pixelsDone'; readonly data: ArrayBuffer }
  /** Geometry parsed: emitter bounds for main-thread hit tests and framing. */
  | { readonly t: 'geometryReady'; readonly len: number; readonly emitters: number; readonly bounds: readonly number[] }
  | { readonly t: 'error'; readonly message: string };
