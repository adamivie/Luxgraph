/**
 * `@/net` — engine connectivity (07 §3.1 `client/`): the net worker that owns
 * the WebSocket and reassembles LXB1 frames, and on the main thread the
 * EngineClient (connection state machine, handshake/resume, JSON-RPC with
 * error mapping, subscriptions, streams, engine clock, web pairing).
 * Framework-free: no React, no store, no styling.
 * Owner: engine agent (docs/dev/M1b-frontend.md).
 */
export { backoffDelay, type BackoffPolicy, DEFAULT_BACKOFF } from './backoff';
export { type ClockSample, EngineClock } from './clock';
export {
  createNetCore,
  type FramePort,
  type NetCore,
  type PostToMain,
  type SocketFactory,
  type SocketLike,
} from './core';
export {
  type AuthMode,
  type ConnState,
  type ConnStateKind,
  EngineClient,
  type EngineClientOptions,
  type ReconnectReport,
  type ResyncReason,
  type SnapshotEvent,
} from './EngineClient';
export { Emitter, stableStringify } from './emitter';
export {
  busyMessage,
  CLIENT_ERROR_CODES,
  type ClientErrorName,
  type ErrorName,
  errorNameForCode,
  LUX_ERROR_CODES,
  type LuxErrorName,
  LuxRpcError,
} from './errors';
export {
  LUXGRAPH_SUBPROTOCOL,
  type MainToNet,
  type NetToMain,
  type StreamCounters,
  type StreamFrameMsg,
} from './messages';
export {
  type AutoTokenOptions,
  autoTokenStore,
  type FetchLike,
  httpOriginForWs,
  indexedDbTokenStore,
  isPairResult,
  memoryTokenStore,
  pairDevice,
  PAIRING_CODE_RE,
  PairingError,
  type PairResult,
  requestLocalSession,
  takeLaunchCode,
  type TokenStore,
} from './pairing';
export { createInProcessPort, type NetWorkerPort, portFromWorker, spawnNetWorker, type WorkerLike } from './port';
export * from './protocol';
export { realTimers, type RequestOptions, RpcClient, type TimerHandle, type Timers } from './rpc';
export {
  type FrameListener,
  isStreamClosedMsg,
  type ManagedStreamLease,
  STREAM_CLOSE_GRACE_MS,
  type StreamEnd,
  type StreamLease,
  StreamManager,
  type StreamSpec,
} from './streams';
export { type RpcCall, SubscriptionManager, type SubSpec } from './subscriptions';
