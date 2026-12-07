/**
 * `@/viewport` — the stage preview renderer (07 §10, docs/dev/M1c-frontend.md
 * §3): LXPG pixel geometry, cameras, the WebGPU/WebGL2 point renderer with
 * bloom and AgX tonemap running in an OffscreenCanvas worker (main-thread
 * fallback), the 2D raster preview, picking, the preview quality controller
 * and the synthetic 1 M-pixel stage for the perf harness.
 * Framework-free worker code: no React, no store, no styling; theme colours
 * arrive from the main thread. May depend on `@/preview` (pixel formats).
 * Owner: stage agent.
 */
export {
  type Aabb3,
  type CameraMatrices,
  cameraMatrices,
  type CameraState,
  type DepthRange,
  frameBounds,
  lerpCamera,
  orbit,
  pan,
  presetView,
  type ViewKind,
  zoomAt,
} from './camera';
export {
  type BackendFactory,
  type ColourFrame,
  type FrameParams,
  type PickResult,
  type RendererBackend,
} from './backend/types';
export { createWebgl2Backend } from './backend/webgl2';
export { createWebgpuBackend } from './backend/webgpu';
export { type GeometryFetch, type GeometryKey, PixelGeometryCache } from './geometryCache';
export {
  createViewportHost,
  probeViewportCapabilities,
  type ViewportCapabilities,
  type ViewportHost,
  type ViewportHostOptions,
} from './host';
export {
  LXPG_EMITTER_ENTRY_LEN,
  LXPG_HEADER_LEN,
  LXPG_MAGIC,
  LXPG_VERSION,
  type LxpgEmitter,
  type LxpgError,
  LxpgField,
  type LxpgFieldName,
  lxpgFieldsQuery,
  parseLxpg,
  type PixelGeometry,
} from './lxpg';
export { EmitterBvh, type EmitterBounds } from './picking';
export {
  type ColourMode,
  type EmitterInfoMsg,
  type MainToViewport,
  type OverlayLayer,
  type PointerLike,
  type RendererBackendKind,
  type ViewportInit,
  type ViewportQuality,
  type ViewportStats,
  type ViewportTheme,
  type ViewportToMain,
} from './protocol';
export {
  type GpuTier,
  HYSTERESIS_MS,
  type LinkClass,
  measureGpuTier,
  POINT_BUDGET,
  PreviewQualityController,
  type QualityInputs,
  type StreamChoice,
} from './quality';
export { createRaster2d, type Raster2d } from './raster2d';
export { createViewportRuntime, type ViewportRuntime } from './runtime';
export { syntheticColours, syntheticStage, type SyntheticStage, type SyntheticStageOptions } from './synthetic';
