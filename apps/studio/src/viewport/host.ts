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

import { type MainToViewport, type ViewportInit, type ViewportToMain } from './protocol';

export interface ViewportHostOptions {
  readonly canvas: HTMLCanvasElement;
  readonly init: Omit<ViewportInit, 'canvas' | 'backend'>;
  /** Force a placement (tests); default: worker when supported. */
  readonly placement?: 'worker' | 'main';
  readonly onMessage: (msg: ViewportToMain) => void;
}

export interface ViewportHost {
  readonly placement: 'worker' | 'main';
  readonly send: (msg: MainToViewport, transfer?: Transferable[]) => void;
  readonly dispose: () => void;
}

export function createViewportHost(_opts: ViewportHostOptions): Promise<ViewportHost> {
  throw new Error('owner: stage agent');
}

/** Capability probe for the placement decision (cached per page). */
export interface ViewportCapabilities {
  readonly offscreenWebgl2: boolean;
  readonly offscreenWebgpu: boolean;
  readonly mainWebgl2: boolean;
  readonly floatTargets: boolean;
}

export function probeViewportCapabilities(): Promise<ViewportCapabilities> {
  throw new Error('owner: stage agent');
}
