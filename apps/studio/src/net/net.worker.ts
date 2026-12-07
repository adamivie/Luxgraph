import { createNetCore } from './core';
import { type MainToNet, type NetToMain } from './messages';

/**
 * Net worker entry (07 §3.3): owns the WebSocket so framing, binary demux and
 * reconnect never block the main thread.
 *
 * The app compiles against the DOM lib (the WebWorker lib conflicts with it in
 * one program), so the worker global is typed by the members used here.
 */
interface NetWorkerScope {
  postMessage(message: NetToMain, transfer: Transferable[]): void;
  addEventListener(type: 'message', listener: (event: MessageEvent<MainToNet>) => void): void;
}

const scope = self as unknown as NetWorkerScope;

const core = createNetCore(
  (msg, transfer) => {
    scope.postMessage(msg, transfer);
  },
  (url, protocols) => new WebSocket(url, protocols),
);

scope.addEventListener('message', (event) => {
  core.handle(event.data);
});
