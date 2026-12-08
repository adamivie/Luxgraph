/**
 * Main-thread side of a viewport (07 §10.1, §5.6): feature-detects
 * OffscreenCanvas + WebGPU/WebGL2 in a worker, transfers the canvas and
 * spawns `viewport.worker.ts`, or falls back to running the runtime on the
 * main thread (budget tier lowered by one). Forwards pointer input, geometry
 * blobs and decoded pixel frames (transfer lists), and exposes the worker's
 * events. Context loss: recreate and re-upload; three losses in 60 s → the 2D
 * preview (07 §10.9).
 *
 * Owner: stage agent.
 */

import { type MainToViewport, type RendererBackendKind, type ViewportInit, type ViewportToMain } from './protocol';
import { createViewportRuntime } from './runtime';

export interface ViewportHostOptions {
  readonly canvas: HTMLCanvasElement;
  readonly init: Omit<ViewportInit, 'canvas' | 'backend'>;
  /** Force a placement (tests); default: worker when supported. */
  readonly placement?: 'worker' | 'main';
  /**
   * Renderer backend. WebGL2 is the reference (goldens, SwiftShader CI);
   * WebGPU is used when asked for and available, falling back to WebGL2.
   */
  readonly backend?: RendererBackendKind;
  readonly onMessage: (msg: ViewportToMain) => void;
}

export interface ViewportHost {
  readonly placement: 'worker' | 'main';
  readonly send: (msg: MainToViewport, transfer?: Transferable[]) => void;
  /** Additional listeners for the viewport's messages (besides `onMessage`). */
  readonly subscribe: (listener: (msg: ViewportToMain) => void) => () => void;
  readonly dispose: () => void;
}

export async function createViewportHost(opts: ViewportHostOptions): Promise<ViewportHost> {
  const caps = await probeViewportCapabilities();
  const listeners = new Set<(msg: ViewportToMain) => void>();
  const deliver = (msg: ViewportToMain): void => {
    opts.onMessage(msg);
    for (const l of listeners) l(msg);
  };
  const subscribe = (l: (msg: ViewportToMain) => void): (() => void) => {
    listeners.add(l);
    return () => listeners.delete(l);
  };
  const wantWorker = opts.placement !== 'main' && caps.offscreenWebgl2;
  const backend: RendererBackendKind =
    opts.backend === 'webgpu' && (wantWorker ? caps.offscreenWebgpu : 'gpu' in navigator) ? 'webgpu' : 'webgl2';
  if (wantWorker) {
    const worker = new Worker(new URL('./viewport.worker.ts', import.meta.url), { type: 'module', name: 'viewport' });
    worker.onmessage = (ev: MessageEvent<ViewportToMain>) => {
      deliver(ev.data);
    };
    worker.onerror = (ev) => {
      deliver({ t: 'error', message: ev.message || 'viewport worker error' });
    };
    const offscreen = opts.canvas.transferControlToOffscreen();
    const init: ViewportInit = { ...opts.init, canvas: offscreen, backend };
    worker.postMessage({ t: 'init', init } satisfies MainToViewport, [offscreen]);
    let disposed = false;
    return {
      placement: 'worker',
      subscribe,
      send: (msg, transfer = []) => {
        if (!disposed) worker.postMessage(msg, transfer);
      },
      dispose: () => {
        if (disposed) return;
        worker.postMessage({ t: 'dispose' } satisfies MainToViewport);
        disposed = true;
        // Give the worker a moment to release GPU resources.
        setTimeout(() => {
          worker.terminate();
        }, 250);
      },
    };
  }
  // Main-thread fallback (07 §5.6): same runtime, one budget tier lower.
  const runtime = createViewportRuntime((msg) => {
    deliver(msg);
  });
  const quality = { ...opts.init.quality, maxPoints: Math.max(100_000, Math.floor(opts.init.quality.maxPoints / 2)) };
  runtime.handle({ t: 'init', init: { ...opts.init, quality, canvas: opts.canvas, backend } });
  return {
    placement: 'main',
    subscribe,
    send: (msg) => {
      runtime.handle(msg);
    },
    dispose: () => {
      runtime.dispose();
    },
  };
}

/** Capability probe for the placement decision (cached per page). */
export interface ViewportCapabilities {
  readonly offscreenWebgl2: boolean;
  readonly offscreenWebgpu: boolean;
  readonly mainWebgl2: boolean;
  readonly floatTargets: boolean;
}

let probed: Promise<ViewportCapabilities> | null = null;

function probe(): ViewportCapabilities {
  const hasOffscreen =
    typeof OffscreenCanvas !== 'undefined' &&
    typeof HTMLCanvasElement !== 'undefined' &&
    'transferControlToOffscreen' in HTMLCanvasElement.prototype;
  let offscreenWebgl2 = false;
  let floatTargets = false;
  if (hasOffscreen) {
    const gl = new OffscreenCanvas(1, 1).getContext('webgl2');
    offscreenWebgl2 = gl !== null;
    if (gl !== null) {
      floatTargets = gl.getExtension('EXT_color_buffer_float') !== null;
      gl.getExtension('WEBGL_lose_context')?.loseContext();
    }
  }
  let mainWebgl2 = offscreenWebgl2;
  if (!mainWebgl2 && typeof document !== 'undefined') {
    const gl = document.createElement('canvas').getContext('webgl2');
    mainWebgl2 = gl !== null;
    if (gl !== null) {
      floatTargets = gl.getExtension('EXT_color_buffer_float') !== null;
      gl.getExtension('WEBGL_lose_context')?.loseContext();
    }
  }
  const offscreenWebgpu = hasOffscreen && typeof navigator !== 'undefined' && 'gpu' in navigator;
  return { offscreenWebgl2, offscreenWebgpu, mainWebgl2, floatTargets };
}

export function probeViewportCapabilities(): Promise<ViewportCapabilities> {
  probed ??= Promise.resolve().then(probe);
  return probed;
}
