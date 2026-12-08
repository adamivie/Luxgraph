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
  DEFAULT_CAMERA,
  type DepthRange,
  easeStandard,
  frameBounds,
  isOrtho,
  lerpCamera,
  orbit,
  pan,
  presetView,
  rayAt,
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
export {
  type GeometryFetch,
  type GeometryKey,
  geometryKeyString,
  type GeometryListener,
  PixelGeometryCache,
} from './geometryCache';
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
  encodeLxpg,
  isLxpgError,
  type LxpgEmitter,
  type LxpgError,
  LxpgField,
  type LxpgFieldName,
  lxpgFieldsQuery,
  parseLxpg,
  PixelFlag,
  type PixelGeometry,
} from './lxpg';
export { EmitterBvh, type EmitterBounds, instanceToPixel, pointInPolygon } from './picking';
export {
  add as vadd,
  cross,
  dot as vdot,
  invert,
  length as vlength,
  lookAt,
  multiply,
  normalize,
  perspective,
  project,
  scale as vscale,
  sub,
  unproject,
  type V3,
} from './mat4';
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
  MAX_STEP_LEVEL,
  measureGpuTier,
  mergeRanges,
  POINT_BUDGET,
  PreviewQualityController,
  qualityFor,
  type QualityInputs,
  type StreamChoice,
} from './quality';
export { createRaster2d, type Raster2d } from './raster2d';
export { estimateBulbM } from './backend/webgl2';
export { createViewportRuntime, geometryBounds, type ViewportRuntime, type ViewportRuntimeOptions } from './runtime';
export {
  gradientColours,
  syntheticColours,
  syntheticStage,
  type SyntheticStage,
  type SyntheticStageOptions,
  wallWidthFor,
} from './synthetic';
