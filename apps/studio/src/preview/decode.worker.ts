import { createDecodeHost, type DecoderInMsg, type DecoderOutMsg } from './decodeHost';

/**
 * Decode worker entry (07 §3.3): lz4 / delta-XOR decoding off the main thread.
 *
 * Frames arrive on the input `MessagePort` that the main thread hands over in an
 * `attach_input` message (the other end is attached to the net worker); control
 * messages (`release`, `geometry_epoch`, …) and the first `attach_input` arrive
 * on the worker global. Output goes to the worker global's consumer.
 *
 * The app compiles against the DOM lib, so the worker global is typed by the
 * members used here.
 */
interface DecodeWorkerScope {
  postMessage(message: DecoderOutMsg, transfer: Transferable[]): void;
  addEventListener(
    type: 'message',
    listener: (event: MessageEvent<DecoderInMsg | { readonly t: 'attach_input'; readonly port: MessagePort }>) => void,
  ): void;
}

const scope = self as unknown as DecodeWorkerScope;

const host = createDecodeHost({
  post: (msg, transfer) => {
    scope.postMessage(msg, transfer);
  },
});

scope.addEventListener('message', (event) => {
  const msg = event.data;
  if (msg.t === 'attach_input') {
    msg.port.onmessage = (ev: MessageEvent<DecoderInMsg>) => {
      host.handle(ev.data);
    };
    return;
  }
  host.handle(msg);
});
