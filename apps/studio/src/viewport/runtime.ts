/**
 * The viewport runtime: owns one backend, the camera and the scene state, and
 * handles {@link MainToViewport} messages. Runs inside the viewport worker
 * (OffscreenCanvas) or, as the fallback of 07 §5.6, on the main thread with
 * the same code. The render loop is driven by `requestAnimationFrame` (worker
 * rAF where available, else a 60 Hz timer aligned to `performance.now()`).
 *
 * Camera navigation runs here so it stays at display rate when the main
 * thread is busy: right-drag (or Alt+left) orbits, middle-drag (or
 * Shift+right) pans, the wheel zooms toward the cursor. Left-button tools
 * (select, marquee, gizmo) are the Stage view's; it only asks for picks.
 * Frames render on demand (camera, colours, overlays), never idle-spin.
 *
 * Owner: stage agent.
 */

import { type BackendFactory, type ColourFrame, type RendererBackend } from './backend/types';
import { createWebgl2Backend } from './backend/webgl2';
import { createWebgpuBackend } from './backend/webgpu';
import {
  type Aabb3,
  cameraMatrices,
  type CameraState,
  DEFAULT_CAMERA,
  frameBounds,
  lerpCamera,
  orbit,
  pan,
  presetView,
  zoomAt,
} from './camera';
import { isLxpgError, parseLxpg, type PixelGeometry } from './lxpg';
import { EmitterBvh } from './picking';
import {
  type ColourMode,
  type MainToViewport,
  type OverlayLayer,
  type PointerLike,
  type RendererBackendKind,
  type ViewportInit,
  type ViewportQuality,
  type ViewportTheme,
  type ViewportToMain,
} from './protocol';

export interface ViewportRuntime {
  readonly handle: (msg: MainToViewport) => void;
  readonly dispose: () => void;
}

export interface ViewportRuntimeOptions {
  /** Backend factories (tests inject fakes). */
  readonly backends?: Partial<Record<RendererBackendKind, BackendFactory>>;
  /** Frame scheduler (tests drive frames manually). */
  readonly schedule?: (cb: () => void) => void;
  readonly now?: () => number;
}

/** Three context losses within this window fall back to the 2D preview (07 §10.9). */
const LOSS_WINDOW_MS = 60_000;
const GLASS_COPY_MIN_MS = 1000 / 30;
const STATS_MS = 500;

/** Bounds of all finite positions (or of the given ranges). */
export function geometryBounds(g: PixelGeometry, ranges: Uint32Array | null = null): Aabb3 | null {
  const pos = g.pos;
  if (pos === null) return null;
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  const scan = (a: number, b: number): void => {
    const step = Math.max(1, Math.floor((b - a) / 200_000));
    for (let i = a; i < b && i < g.len; i += step)
      for (let k = 0; k < 3; k += 1) {
        const v = pos[i * 3 + k] ?? NaN;
        if (!Number.isFinite(v)) continue;
        if (v < (min[k] ?? 0)) min[k] = v;
        if (v > (max[k] ?? 0)) max[k] = v;
      }
  };
  if (ranges === null) scan(0, g.len);
  else for (let i = 0; i + 1 < ranges.length; i += 2) scan(ranges[i] ?? 0, ranges[i + 1] ?? 0);
  if (!Number.isFinite(min[0] ?? NaN)) return null;
  return { min: [min[0] ?? 0, min[1] ?? 0, min[2] ?? 0], max: [max[0] ?? 0, max[1] ?? 0, max[2] ?? 0] };
}

function defaultSchedule(cb: () => void): void {
  const raf = (globalThis as { requestAnimationFrame?: (f: () => void) => number }).requestAnimationFrame;
  if (typeof raf === 'function') raf(cb);
  else setTimeout(cb, 1000 / 60 - (performance.now() % (1000 / 60)));
}

export function createViewportRuntime(
  post: (msg: ViewportToMain, transfer: Transferable[]) => void,
  opts: ViewportRuntimeOptions = {},
): ViewportRuntime {
  const now = opts.now ?? (() => performance.now());
  const schedule = opts.schedule ?? defaultSchedule;
  const factories: Record<RendererBackendKind, BackendFactory> = {
    webgpu: opts.backends?.webgpu ?? createWebgpuBackend,
    webgl2: opts.backends?.webgl2 ?? createWebgl2Backend,
  };

  let init: ViewportInit | null = null;
  let backend: RendererBackend | null = null;
  let disposed = false;
  let camera: CameraState = DEFAULT_CAMERA;
  let anim: { from: CameraState; to: CameraState; start: number; ms: number } | null = null;
  let width = 1;
  let height = 1;
  let dpr = 1;
  let quality: ViewportQuality | null = null;
  let theme: ViewportTheme | null = null;
  let geometry: PixelGeometry | null = null;
  let bvh: EmitterBvh | null = null;
  /** The colours on the GPU, kept (with the buffer behind them) for context-loss restore. */
  let lastColours: ColourFrame | null = null;
  let heldBuffer: ArrayBuffer | null = null;
  /**
   * The newest frame not yet uploaded. Frames arriving faster than the
   * viewport draws are coalesced: only the latest is uploaded, once per drawn
   * frame, and superseded buffers go straight back to the decode pool.
   */
  let pending: {
    readonly frame: ColourFrame;
    readonly buffer: ArrayBuffer;
    readonly at: number;
    /** Decode start → arrival here, ms (null without `decodeStartedAt`). */
    readonly handoff: number | null;
  } | null = null;
  let mode: { colour: ColourMode; exposure: number; showUnlit: boolean; bulbScale: number; showScenery: boolean } = {
    colour: 'design',
    exposure: 1,
    showUnlit: true,
    bulbScale: 1,
    showScenery: true,
  };
  let stale = false;
  const overlays = new Map<OverlayLayer, { ranges: Uint32Array; color: readonly [number, number, number] | null }>();
  const transforms = new Map<number, Float32Array>();
  let cameraFramed = false;
  let dirty = true;
  let scheduled = false;
  let cameraDirty = false;
  let drag: { x: number; y: number; kind: 'orbit' | 'pan' } | null = null;
  let hoverAt: { x: number; y: number } | null = null;
  let lastHover: number | null = null;
  const losses: number[] = [];
  let lastGlass = 0;
  let glassBusy = false;
  // Stats.
  let frames = 0;
  let cpuAcc = 0;
  let uploadAcc = 0;
  let statsStart = now();
  let lastFrameAt = 0;
  let dropped = 0;
  let intervals: number[] = [];
  let received = 0;
  let latencies: number[] = [];
  let supersededAges: number[] = [];
  let frameWork: number[] = [];
  let decodeToDraw: number[] = [];
  let points = 0;

  const releaseHeld = (): void => {
    if (heldBuffer === null) return;
    post({ t: 'pixelsDone', data: heldBuffer }, [heldBuffer]);
    heldBuffer = null;
  };

  const aspect = (): number => width / Math.max(1, height);

  const request = (): void => {
    dirty = true;
    if (scheduled || disposed) return;
    scheduled = true;
    schedule(frame);
  };

  const applyBackendState = (b: RendererBackend): void => {
    if (theme !== null) b.setTheme(theme);
    if (quality !== null) b.setQuality(quality);
    b.resize(width / dpr, height / dpr, dpr);
    if (geometry !== null) b.setGeometry(geometry);
    for (const [e, m] of transforms) b.setEmitterTransform(e, m);
    for (const [layer, ov] of overlays) b.setOverlay(layer, ov.ranges, ov.color);
    if (lastColours !== null) b.uploadColours(lastColours);
  };

  const createBackend = async (kind: RendererBackendKind, canvas: ViewportInit['canvas']): Promise<RendererBackend> => {
    try {
      return await factories[kind](canvas);
    } catch (err) {
      if (kind === 'webgpu') return factories.webgl2(canvas);
      throw err;
    }
  };

  const watchContext = (canvas: ViewportInit['canvas']): void => {
    canvas.addEventListener('webglcontextlost', (ev: Event) => {
      ev.preventDefault();
      const t = now();
      losses.push(t);
      while (losses.length > 0 && t - (losses[0] ?? t) > LOSS_WINDOW_MS) losses.shift();
      post({ t: 'contextLost', restoring: losses.length < 3 }, []);
    });
    canvas.addEventListener('webglcontextrestored', () => {
      if (init === null || losses.length >= 3) return;
      backend?.dispose();
      backend = null;
      void createBackend('webgl2', canvas).then((b) => {
        backend = b;
        applyBackendState(b);
        request();
      });
    });
  };

  const frame = (): void => {
    scheduled = false;
    if (disposed) return;
    const t = now();
    if (anim !== null) {
      const k = anim.ms <= 0 ? 1 : (t - anim.start) / anim.ms;
      camera = lerpCamera(anim.from, anim.to, k);
      cameraDirty = true;
      if (k >= 1) anim = null;
      dirty = true;
    }
    if (hoverAt !== null && bvh !== null && drag === null) {
      const m = cameraMatrices(camera, aspect(), 'neg_one_to_one');
      const e = bvh.hover((hoverAt.x / width) * 2 - 1, 1 - (hoverAt.y / height) * 2, m);
      hoverAt = null;
      if (e !== lastHover) {
        lastHover = e;
        post({ t: 'hover', pixel: null, emitter: e }, []);
      }
    }
    if (cameraDirty) {
      cameraDirty = false;
      post({ t: 'camera', cam: camera }, []);
    }
    let drawnHandoff: number | null = null;
    if (dirty && backend !== null) {
      dirty = false;
      if (pending !== null) {
        drawnHandoff = pending.handoff;
        const upStart = now();
        backend.uploadColours(pending.frame);
        uploadAcc += now() - upStart;
        latencies.push(t - pending.at);
        releaseHeld();
        lastColours = pending.frame;
        heldBuffer = pending.buffer;
        pending = null;
      }
      const depth = backend.kind === 'webgpu' ? 'zero_to_one' : 'neg_one_to_one';
      const start = now();
      backend.render({
        camera: cameraMatrices(camera, aspect(), depth),
        colour: mode.colour,
        exposure: mode.exposure * (stale ? 0.4 : 1),
        showUnlit: mode.showUnlit,
        bulbScale: mode.bulbScale,
        width,
        height,
      });
      const cpu = now() - start;
      cpuAcc += cpu;
      frames += 1;
      if (lastFrameAt > 0) intervals.push(t - lastFrameAt);
      if (lastFrameAt > 0 && t - lastFrameAt > 1000 / 60 + 8)
        dropped += Math.floor((t - lastFrameAt) / (1000 / 60)) - 1;
      lastFrameAt = t;
      maybeGlassCopy(t);
      const work = now() - t;
      frameWork.push(work);
      if (drawnHandoff !== null) decodeToDraw.push(drawnHandoff + work);
    }
    if (t - statsStart >= STATS_MS) {
      const secs = (t - statsStart) / 1000;
      post(
        {
          t: 'stats',
          stats: {
            fps: frames / secs,
            gpuMs: backend?.gpuTimeMs() ?? null,
            cpuMs: frames > 0 ? cpuAcc / frames : 0,
            uploadMs: frames > 0 ? uploadAcc / frames : 0,
            points,
            framesDropped: dropped,
            frameIntervalsMs: intervals,
            framesReceived: received,
            presentLatencyMs: latencies,
            supersededAgesMs: supersededAges,
            frameWorkMs: frameWork,
            gpuFrameMs: backend?.takeGpuSamplesMs?.() ?? [],
            decodeToDrawMs: decodeToDraw,
            gpuPhaseMs: backend?.takeGpuPhaseSamplesMs?.() ?? { bulbs: [], bloom: [], composite: [] },
            bulbDraws: backend?.takeBulbDraws?.() ?? { points: 0, quads: 0, attrPos: 0, attrCol: 0 },
          },
        },
        [],
      );
      intervals = [];
      received = 0;
      latencies = [];
      supersededAges = [];
      frameWork = [];
      decodeToDraw = [];
      frames = 0;
      cpuAcc = 0;
      uploadAcc = 0;
      dropped = 0;
      statsStart = t;
    }
    if (anim !== null) request();
  };

  const maybeGlassCopy = (t: number): void => {
    const canvas = init?.canvas;
    if (init?.glassCopy !== true || canvas === undefined || glassBusy || t - lastGlass < GLASS_COPY_MIN_MS) return;
    if (typeof createImageBitmap !== 'function') return;
    lastGlass = t;
    glassBusy = true;
    createImageBitmap(canvas, {
      resizeWidth: Math.max(1, Math.round(width / 4)),
      resizeHeight: Math.max(1, Math.round(height / 4)),
      resizeQuality: 'low',
    }).then(
      (bitmap) => {
        glassBusy = false;
        if (disposed) bitmap.close();
        else post({ t: 'glassCopy', bitmap }, [bitmap]);
      },
      () => {
        glassBusy = false;
      },
    );
  };

  const animateTo = (to: CameraState, ms: number): void => {
    if (ms <= 0) {
      anim = null;
      camera = to;
      cameraDirty = true;
    } else anim = { from: camera, to, start: now(), ms };
    request();
  };

  const onInput = (ev: PointerLike): void => {
    switch (ev.type) {
      case 'down': {
        const right = (ev.buttons & 2) !== 0;
        const middle = (ev.buttons & 4) !== 0;
        const left = (ev.buttons & 1) !== 0;
        if (middle || (right && ev.shift)) drag = { x: ev.x, y: ev.y, kind: 'pan' };
        else if (right || (left && ev.alt)) drag = { x: ev.x, y: ev.y, kind: 'orbit' };
        if (drag !== null) anim = null;
        return;
      }
      case 'move': {
        if (drag === null) {
          hoverAt = { x: ev.x, y: ev.y };
          request();
          return;
        }
        const dx = ev.x - drag.x;
        const dy = ev.y - drag.y;
        drag = { ...drag, x: ev.x, y: ev.y };
        camera = drag.kind === 'orbit' ? orbit(camera, dx, dy) : pan(camera, dx, dy, height / dpr);
        cameraDirty = true;
        request();
        return;
      }
      case 'up':
        drag = null;
        return;
      case 'leave':
        drag = null;
        hoverAt = null;
        if (lastHover !== null) {
          lastHover = null;
          post({ t: 'hover', pixel: null, emitter: null }, []);
        }
        return;
      case 'wheel': {
        anim = null;
        const cssW = width / dpr;
        const cssH = height / dpr;
        camera = zoomAt(camera, ev.deltaY, (ev.x / cssW) * 2 - 1, 1 - (ev.y / cssH) * 2, aspect());
        cameraDirty = true;
        request();
        return;
      }
    }
  };

  const setGeometryBlob = (lxpg: ArrayBuffer): void => {
    const g = parseLxpg(lxpg);
    if (isLxpgError(g)) {
      post({ t: 'error', message: `pixel geometry: ${g.kind}` }, []);
      return;
    }
    geometry = g;
    bvh = g.pos === null ? null : new EmitterBvh(g.emitters, g.pos);
    points = g.len;
    // Colour frames index the old table; drop them until the next frame arrives.
    const outOfRange = (c: ColourFrame): boolean => c.first + (c.count - 1) * c.decimate >= g.len;
    if (lastColours !== null && outOfRange(lastColours)) {
      lastColours = null;
      releaseHeld();
    }
    if (pending !== null && outOfRange(pending.frame)) {
      post({ t: 'pixelsDone', data: pending.buffer }, [pending.buffer]);
      pending = null;
    }
    backend?.setGeometry(g);
    const b = geometryBounds(g);
    if (b !== null && !cameraFramed) {
      cameraFramed = true;
      camera = presetView('perspective', b, aspect());
      cameraDirty = true;
    }
    const bounds: number[] = [];
    for (const e of bvh?.bounds ?? []) bounds.push(...e.min, ...e.max);
    post({ t: 'geometryReady', len: g.len, emitters: g.emitters.length, bounds }, []);
    request();
  };

  const handle = (msg: MainToViewport): void => {
    if (disposed) return;
    switch (msg.t) {
      case 'init': {
        init = msg.init;
        width = Math.max(1, Math.round(msg.init.width * msg.init.dpr));
        height = Math.max(1, Math.round(msg.init.height * msg.init.dpr));
        dpr = msg.init.dpr;
        quality = msg.init.quality;
        theme = msg.init.theme;
        camera = msg.init.camera;
        watchContext(msg.init.canvas);
        void createBackend(msg.init.backend, msg.init.canvas).then(
          (b) => {
            if (disposed) {
              b.dispose();
              return;
            }
            backend = b;
            applyBackendState(b);
            post({ t: 'ready', backend: b.kind }, []);
            request();
          },
          (err: unknown) => {
            post({ t: 'error', message: err instanceof Error ? err.message : String(err) }, []);
          },
        );
        return;
      }
      case 'geometry':
        setGeometryBlob(msg.lxpg);
        return;
      case 'pixels': {
        const at = now();
        received += 1;
        if (pending !== null) {
          supersededAges.push(at - pending.at);
          post({ t: 'pixelsDone', data: pending.buffer }, [pending.buffer]);
        }
        pending = {
          at,
          handoff: msg.decodeStartedAt === undefined ? null : performance.timeOrigin + at - msg.decodeStartedAt,
          frame: {
            format: msg.format,
            first: msg.first,
            count: msg.count,
            decimate: msg.decimate,
            data: new Uint8Array(msg.data),
          },
          buffer: msg.data,
        };
        stale = msg.stale;
        request();
        return;
      }
      case 'camera':
        animateTo(msg.cam, msg.animateMs);
        return;
      case 'view': {
        const b = geometry === null ? null : geometryBounds(geometry);
        animateTo(presetView(msg.kind, b ?? { min: [-5, 0, -1], max: [5, 3, 1] }, aspect()), 200);
        return;
      }
      case 'frame': {
        if (geometry === null) return;
        const sel = overlays.get('selection')?.ranges ?? null;
        const b = geometryBounds(geometry, msg.what === 'selection' ? sel : null);
        if (b !== null) animateTo(frameBounds(camera, b, aspect()), 200);
        return;
      }
      case 'input':
        onInput(msg.ev);
        return;
      case 'overlay':
        if (msg.ranges.length === 0) overlays.delete(msg.layer);
        else overlays.set(msg.layer, { ranges: msg.ranges, color: msg.color ?? null });
        backend?.setOverlay(msg.layer, msg.ranges, msg.color ?? null);
        request();
        return;
      case 'emitterTransform':
        transforms.set(msg.emitter, msg.mat4);
        backend?.setEmitterTransform(msg.emitter, msg.mat4);
        request();
        return;
      case 'clearEmitterTransforms':
        for (const e of transforms.keys()) backend?.setEmitterTransform(e, null);
        transforms.clear();
        request();
        return;
      case 'mode':
        mode = {
          colour: msg.colour,
          exposure: msg.exposure,
          showUnlit: msg.showUnlit,
          bulbScale: msg.bulbScale,
          showScenery: msg.showScenery,
        };
        request();
        return;
      case 'quality':
        quality = msg.quality;
        backend?.setQuality(msg.quality);
        request();
        return;
      case 'probe':
        backend?.setProbe?.(msg.probe);
        request();
        return;
      case 'resize':
        width = Math.max(1, Math.round(msg.width * msg.dpr));
        height = Math.max(1, Math.round(msg.height * msg.dpr));
        dpr = msg.dpr;
        backend?.resize(msg.width, msg.height, msg.dpr);
        request();
        return;
      case 'pick': {
        const b = backend;
        if (b === null) {
          post({ t: 'picked', id: msg.id, pixel: null, emitter: null }, []);
          return;
        }
        void b.pick(msg.x, msg.y).then(
          (r) => {
            post({ t: 'picked', id: msg.id, pixel: r.pixel, emitter: r.emitter }, []);
          },
          () => {
            post({ t: 'picked', id: msg.id, pixel: null, emitter: null }, []);
          },
        );
        // The pick pass draws into its own target; redraw the visible frame.
        request();
        return;
      }
      case 'pickRect': {
        const cssW = width / dpr;
        const cssH = height / dpr;
        const toNdc = (x: number, y: number): readonly [number, number] => [(x / cssW) * 2 - 1, 1 - (y / cssH) * 2];
        const [x0, y0] = toNdc(msg.x0, msg.y0);
        const [x1, y1] = toNdc(msg.x1, msg.y1);
        const emitters =
          bvh === null
            ? new Uint32Array(0)
            : bvh.marquee(x0, y0, x1, y1, cameraMatrices(camera, aspect(), 'neg_one_to_one'));
        post({ t: 'pickedRect', id: msg.id, emitters }, [emitters.buffer]);
        return;
      }
      case 'dispose':
        dispose();
        return;
    }
  };

  const dispose = (): void => {
    if (disposed) return;
    disposed = true;
    backend?.dispose();
    backend = null;
    geometry = null;
    bvh = null;
  };

  return { handle, dispose };
}
