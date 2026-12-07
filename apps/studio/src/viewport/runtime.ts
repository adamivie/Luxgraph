/**
 * The viewport runtime: owns one backend, the camera and the scene state, and
 * handles {@link MainToViewport} messages. Runs inside the viewport worker
 * (OffscreenCanvas) or, as the fallback of 07 §5.6, on the main thread with
 * the same code. The render loop is driven by `requestAnimationFrame` (worker
 * rAF where available, else a 60 Hz timer aligned to `performance.now()`).
 *
 * Owner: stage agent.
 */

import { type MainToViewport, type ViewportToMain } from './protocol';

export interface ViewportRuntime {
  readonly handle: (msg: MainToViewport) => void;
  readonly dispose: () => void;
}

export function createViewportRuntime(_post: (msg: ViewportToMain, transfer: Transferable[]) => void): ViewportRuntime {
  throw new Error('owner: stage agent');
}
