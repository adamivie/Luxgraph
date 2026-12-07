import { type EncodedFrameMsg } from '@/preview';

/**
 * Messages between the main thread and the net worker (07 §3.3–§3.4).
 *
 * The worker owns the WebSocket. Text frames (JSON-RPC 2.0, 01 §10.1) are
 * forwarded as strings — the main thread parses them. Binary frames (LXB1,
 * 01 §10.8) are header-parsed and reassembled in the worker, then transferred
 * as `ArrayBuffer`s (never structured-cloned): `pixels`/`surface`/`node_tap`
 * frames go to the decode port when one is attached, everything else to main.
 */

/** WebSocket subprotocol: the protocol major version (01 §10.1). */
export const LUXGRAPH_SUBPROTOCOL = 'luxgraph.v1';

/**
 * A complete LXB1 frame (all chunks reassembled). The payload is
 * `new Uint8Array(buffer, offset, length)`; `buffer` was transferred. The same
 * message goes to the decode worker (07 §3.4).
 */
export type StreamFrameMsg = EncodedFrameMsg;

/** Per-stream binary counters, reported on request. */
export interface StreamCounters {
  readonly streamId: number;
  readonly completed: number;
  readonly discardedPartials: number;
  readonly rejectedChunks: number;
  readonly droppedFrames: number;
}

/** Main → net worker. */
export type MainToNet =
  | { readonly t: 'connect'; readonly url: string }
  | { readonly t: 'send'; readonly text: string }
  | { readonly t: 'close'; readonly code?: number; readonly reason?: string }
  /** Route decodable frames (pixels, surface, node_tap) to this port (the decode worker). */
  | { readonly t: 'attach_decoder'; readonly port: MessagePort }
  /** Forget reassembly state of a stream (closed or reopened). */
  | { readonly t: 'reset_stream'; readonly streamId: number }
  | { readonly t: 'get_stats' };

/** Net worker → main. */
export type NetToMain =
  | { readonly t: 'open'; readonly protocol: string }
  | { readonly t: 'text'; readonly data: string }
  /** A binary message that is not LXB1 or not well-formed (raw bytes for diagnostics are not kept). */
  | { readonly t: 'binary_error'; readonly error: string }
  | StreamFrameMsg
  | { readonly t: 'stats'; readonly streams: readonly StreamCounters[] }
  | { readonly t: 'close'; readonly code: number; readonly reason: string; readonly wasClean: boolean }
  | { readonly t: 'error'; readonly message: string }
  /** A `send` arrived while no socket was open; nothing was transmitted. */
  | { readonly t: 'send_failed'; readonly text: string };

/** LXB1 kinds the net worker routes to the decode port (07 §3.4). */
export const DECODE_ROUTED_KINDS: ReadonlySet<number> = new Set([1, 2, 3]);
