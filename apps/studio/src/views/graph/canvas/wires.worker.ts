/**
 * Wire worker (B2 doc §6): owns the wire canvas' transferred
 * `OffscreenCanvas` and rasterises the wires there, so a pan/zoom frame costs
 * the main thread a `postMessage` of the viewport instead of stroking and
 * uploading every visible wire (under a software rasteriser that was the
 * largest main-thread cost per frame). All logic lives in `WireLayer` and
 * `WireRenderer`, which the main-thread fallback shares.
 *
 * Owner: canvas agent.
 */

import { globalFrameSource } from './frameCoalescer';
import { type MainToWires, WireRenderer } from './wireRenderer';
import { WireLayer } from './WireLayer';

interface WorkerScope {
  onmessage: ((ev: MessageEvent<MainToWires>) => void) | null;
  close: () => void;
}

const scope = self as unknown as WorkerScope;
let renderer: WireRenderer | null = null;

scope.onmessage = (ev) => {
  const msg = ev.data;
  if (msg.t === 'init') {
    renderer = new WireRenderer(new WireLayer(msg.canvas, msg.theme), globalFrameSource());
    return;
  }
  renderer?.handle(msg);
  if (msg.t === 'dispose') {
    renderer = null;
    scope.close();
  }
};
