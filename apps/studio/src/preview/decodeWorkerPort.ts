import { type DecoderInMsg, type DecoderOutMsg } from './decodeHost';

/** Main-thread handle to the decode worker. */
export interface DecodeWorkerHandle {
  /** Control messages: `release`, `geometry_epoch`, `reset_stream`, `close_stream`, `reclaim`. */
  readonly post: (msg: Exclude<DecoderInMsg, { t: 'frame' }>, transfer?: Transferable[]) => void;
  /** Hands over the port on which encoded frames arrive (its other end goes to the net worker). */
  readonly attachInput: (port: MessagePort) => void;
  readonly subscribe: (listener: (msg: DecoderOutMsg) => void) => () => void;
  readonly terminate: () => void;
}

/** Starts the decode worker (an ES-module worker bundled by Vite). */
export function spawnDecodeWorker(): DecodeWorkerHandle {
  const worker = new Worker(new URL('./decode.worker.ts', import.meta.url), { type: 'module', name: 'lux-decode' });
  return {
    post(msg, transfer = []) {
      worker.postMessage(msg, transfer);
    },
    attachInput(port) {
      worker.postMessage({ t: 'attach_input', port }, [port]);
    },
    subscribe(listener) {
      const onMessage = (ev: MessageEvent<DecoderOutMsg>): void => {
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
