/**
 * Viewport worker entry (07 §3.3, §10.1): wires the runtime to the worker
 * global. All logic lives in `runtime.ts` so it is testable without a worker.
 *
 * Owner: stage agent.
 */

import { type MainToViewport, type ViewportToMain } from './protocol';
import { createViewportRuntime } from './runtime';

interface WorkerScope {
  onmessage: ((ev: MessageEvent<MainToViewport>) => void) | null;
  postMessage: (msg: ViewportToMain, transfer: Transferable[]) => void;
}

const scope = self as unknown as WorkerScope;
const runtime = createViewportRuntime((msg, transfer) => {
  scope.postMessage(msg, transfer);
});
scope.onmessage = (ev) => {
  runtime.handle(ev.data);
};
