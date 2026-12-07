import { createNetCore, type NetCore, type SocketFactory } from './core';
import { type MainToNet, type NetToMain } from './messages';

/** Main-thread handle to the net worker. */
export interface NetWorkerPort {
  /** `transfer` is needed only for `attach_decoder` (the `MessagePort`). */
  post(msg: MainToNet, transfer?: Transferable[]): void;
  /** Subscribe to worker messages; returns the unsubscribe function. */
  subscribe(listener: (msg: NetToMain) => void): () => void;
  terminate(): void;
}

/** The subset of `Worker` a port needs (lets tests use a fake). */
export interface WorkerLike {
  postMessage(msg: MainToNet, transfer: Transferable[]): void;
  addEventListener(type: 'message', listener: (ev: MessageEvent<NetToMain>) => void): void;
  removeEventListener(type: 'message', listener: (ev: MessageEvent<NetToMain>) => void): void;
  terminate(): void;
}

export function portFromWorker(worker: WorkerLike): NetWorkerPort {
  return {
    post(msg, transfer = []) {
      worker.postMessage(msg, transfer);
    },
    subscribe(listener) {
      const onMessage = (ev: MessageEvent<NetToMain>): void => {
        listener(ev.data);
      };
      worker.addEventListener('message', onMessage);
      return () => {
        worker.removeEventListener('message', onMessage);
      };
    },
    terminate() {
      worker.terminate();
    },
  };
}

/** Starts the net worker (an ES-module worker bundled by Vite). */
export function spawnNetWorker(): NetWorkerPort {
  const worker = new Worker(new URL('./net.worker.ts', import.meta.url), { type: 'module', name: 'lux-net' });
  return portFromWorker(worker);
}

/**
 * A net "worker" running on the calling thread: the same {@link createNetCore}
 * behind the {@link NetWorkerPort} interface. Used by tests (with a mock
 * engine's socket factory) and as the fallback where module workers are
 * unavailable. Messages are delivered asynchronously (microtask), like a worker.
 */
export function createInProcessPort(openSocket: SocketFactory): NetWorkerPort & { readonly core: NetCore } {
  const listeners = new Set<(msg: NetToMain) => void>();
  let terminated = false;
  const core = createNetCore((msg) => {
    if (terminated) return;
    queueMicrotask(() => {
      if (terminated) return;
      for (const l of [...listeners]) l(msg);
    });
  }, openSocket);
  return {
    core,
    post(msg) {
      if (!terminated) core.handle(msg);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    terminate() {
      if (terminated) return;
      core.handle({ t: 'close', code: 1000, reason: 'terminated' });
      terminated = true;
      listeners.clear();
    },
  };
}
