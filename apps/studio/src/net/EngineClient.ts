/**
 * EngineClient (07 §3.1, §4.2): the app's facade to the engine.
 *
 * Runs on the main thread on top of the net worker (which owns the socket and
 * reassembles binary frames, 07 §3.3) and implements the connection state
 * machine of 07 §4.2:
 *
 * ```
 * idle ─connect─► connecting ─open─► handshaking ─hello ok, resume "ok"─► live (server replays patches)
 *                                        │        ─hello ok, otherwise──► syncing(subscriptions → snapshot → streams) ─► live
 *                                        ├─ Unauthorized ─► auth_required ─pair/token─► connecting
 *                                        └─ VersionMismatch ─► incompatible (terminal)
 * live ─ gap / doc.reset ─► resyncing(reason) ─ doc.snapshot ─► live
 * any connected state ─ socket closed ─► reconnecting ─backoff─► connecting (hello carries resume)
 * ```
 *
 * Subscriptions are acquired before the snapshot so no patch can fall between
 * the snapshot and the subscription; `doc.patch` notifications that arrive
 * while (re)syncing are buffered and released right after the snapshot (the
 * state layer drops those already contained in it by rev).
 *
 * Queued input while disconnected (07 §4.2): live ops are dropped; document
 * commands already sent but unacknowledged are retransmitted with the same
 * `seq` after a successful resume (idempotent on the engine, 01 §10.9); when
 * the session could not be resumed they are rejected as `Disconnected` (their
 * outcome is in the fresh snapshot, and a retransmit could apply them twice);
 * new document commands are refused with `NotConnected`.
 */

import { backoffDelay, type BackoffPolicy, DEFAULT_BACKOFF } from './backoff';
import { EngineClock } from './clock';
import { Emitter } from './emitter';
import { CLIENT_ERROR_CODES, LUX_ERROR_CODES, LuxRpcError } from './errors';
import { type NetToMain, type StreamFrameMsg } from './messages';
import { pairDevice, type FetchLike, type TokenStore } from './pairing';
import { type NetWorkerPort } from './port';
import {
  type ApplyResult,
  CLIENT_FEATURES,
  type ClientInfo,
  type CommandEnvelope,
  type DocRev,
  type HelloAuth,
  type HelloParams,
  type HelloResult,
  isApplyResult,
  isDocResetMsg,
  isDocSnapshotResult,
  isHelloResult,
  isRecord,
  isPingResult,
  PROTOCOL,
} from './protocol';
import { realTimers, type RequestOptions, RpcClient, type TimerHandle, type Timers } from './rpc';
import {
  type FrameListener,
  isStreamClosedMsg,
  type ManagedStreamLease,
  type StreamEvents,
  StreamManager,
  type StreamSpec,
} from './streams';
import { type SubSpec, SubscriptionManager } from './subscriptions';

/** Connection state (07 §4.2). */
export type ConnState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'connecting'; readonly attempt: number; readonly nextRetryAt?: number }
  | { readonly kind: 'handshaking' }
  | { readonly kind: 'auth_required'; readonly method: 'pairing' | 'token' }
  | { readonly kind: 'incompatible'; readonly serverMajors: readonly number[] }
  | { readonly kind: 'syncing'; readonly phase: 'snapshot' | 'subscriptions' | 'streams' }
  /** `rev` is the doc rev when the client went live (the store's `doc.rev` is the current one). */
  | { readonly kind: 'live'; readonly rev: DocRev; readonly epoch: number; readonly rttMs: number }
  | { readonly kind: 'resyncing'; readonly reason: 'gap' | 'lag' | 'reset' | 'resume_failed' }
  | { readonly kind: 'reconnecting'; readonly since: number; readonly attempt: number; readonly resumable: boolean };

export type ConnStateKind = ConnState['kind'];
export type ResyncReason = Extract<ConnState, { kind: 'resyncing' }>['reason'];

/**
 * How the client authenticates:
 * - `token`: a token provided by the host (desktop shell `engine_endpoint`, 07 §2.2);
 * - `pairing`: the web build's stored device token, else the pairing screen (07 §2.3);
 * - `none`: loopback engine with `auth.mode = "none"`.
 */
export type AuthMode = 'token' | 'pairing' | 'none';

export interface EngineClientOptions {
  /** `ws[s]://host:port/ws`. */
  readonly url: string;
  readonly transport: NetWorkerPort;
  readonly client: ClientInfo;
  readonly authMode: AuthMode;
  /** Credential storage (required unless `authMode` is `none`). */
  readonly tokens?: TokenStore;
  /** The doc rev the state layer holds (for `resume`), or null if it holds none. */
  readonly docRev: () => DocRev | null;
  readonly timers?: Timers;
  readonly random?: () => number;
  readonly backoff?: BackoffPolicy;
  /** Default request timeout (10 s). */
  readonly requestTimeoutMs?: number;
  /** `doc.snapshot` timeout (60 s; snapshots can be 16 MiB). */
  readonly snapshotTimeoutMs?: number;
  /** The engine closes a socket without hello after 5 s; we give up waiting for the hello reply after this. */
  readonly helloTimeoutMs?: number;
  /** `sys.ping` interval (2 s, 07 §4.8). */
  readonly pingIntervalMs?: number;
  /** The engine keeps a session for 60 s after disconnect (01 §10.9). */
  readonly sessionRetentionMs?: number;
  /** For pairing over REST (web). */
  readonly fetch?: FetchLike;
  /** Wall clock for {@link ReconnectReport.at} (default `Date.now`). */
  readonly wallClock?: () => number;
}

/**
 * How the last reconnect ended (07 §4.4, 01 §10.9), for the connection panel
 * and the reconnect banner: the session was resumed (missed patches replayed,
 * unacknowledged commands retransmitted with their `seq`) or the document was
 * re-synchronized from a snapshot (unacknowledged commands reported as not
 * applied, never retransmitted).
 */
export type ReconnectReport =
  | {
      readonly outcome: 'resumed';
      /** Wall-clock time (ms since the epoch). */
      readonly at: number;
      /** Patches the engine replayed (doc revisions missed while away). */
      readonly replayedPatches: number;
      /** Unacknowledged commands sent again with the same `seq` (idempotent, 01 §6.1). */
      readonly retransmitted: number;
    }
  | {
      readonly outcome: 'resynced';
      readonly at: number;
      /** `session_expired`: the engine no longer kept the session; `too_late`: the client gave up resuming. */
      readonly reason: 'session_expired' | 'too_late';
      /** Unacknowledged commands reported as not applied. */
      readonly rejected: number;
    };

export interface SnapshotEvent {
  readonly rev: DocRev;
  readonly doc: unknown;
  readonly reason: 'initial' | ResyncReason;
}

interface Unacked {
  readonly envelope: CommandEnvelope;
  readonly resolve: (r: ApplyResult) => void;
  readonly reject: (e: LuxRpcError) => void;
  sent: boolean;
}

const CLOSE_VERSION_MISMATCH = 4426;

export class EngineClient {
  readonly clock = new EngineClock();
  readonly subscriptions: SubscriptionManager;
  readonly streams: StreamManager;

  private stateValue: ConnState = { kind: 'idle' };
  private readonly stateEvents = new Emitter<[ConnState]>();
  private readonly notificationEvents = new Emitter<[string, unknown]>();
  private readonly snapshotEvents = new Emitter<[SnapshotEvent]>();
  private readonly frameEvents = new Emitter<[StreamFrameMsg]>();
  private readonly errorEvents = new Emitter<[string]>();
  private readonly streamIdEvents = new Emitter<['opened' | 'closed', StreamSpec, number]>();
  /** Failed `stream.open` / `stream.close` per spec (M1c B2: node taps refused with `Busy`). */
  private readonly streamErrorEvents = new Emitter<[StreamSpec, unknown]>();
  private readonly reconnectEvents = new Emitter<[ReconnectReport]>();
  private lastReconnectValue: ReconnectReport | null = null;

  private readonly opts: EngineClientOptions;
  private readonly timers: Timers;
  private readonly random: () => number;
  private readonly rpc: RpcClient;
  private readonly unsubscribeTransport: () => void;

  private socketOpen = false;
  private attempt = 0;
  private retryTimer: TimerHandle | null = null;
  private pingTimer: TimerHandle | null = null;
  private helloTimer: TimerHandle | null = null;
  /** Incremented per socket so async work of a dead connection is ignored. */
  private connGen = 0;
  private sessionInfo: HelloResult | null = null;
  private lastSessionAliveAt = 0;
  private nextSeq = 1;
  private readonly unacked = new Map<number, Unacked>();
  private bufferedPatches: unknown[] | null = null;
  private resyncInFlight = false;
  private rttMs = 0;
  private epoch = 0;
  /** A refused token being forgotten; loads wait for it. */
  private tokenReset: Promise<void> = Promise.resolve();
  /** A new credential was acquired after a refusal; reset once a session is established. */
  private reacquired = false;

  constructor(opts: EngineClientOptions) {
    this.opts = opts;
    this.timers = opts.timers ?? realTimers;
    this.random = opts.random ?? Math.random;
    this.rpc = new RpcClient({
      send: (text) => {
        if (!this.socketOpen) return false;
        this.opts.transport.post({ t: 'send', text });
        return true;
      },
      timers: this.timers,
      defaultTimeoutMs: opts.requestTimeoutMs ?? 10_000,
      onNotification: (method, params) => {
        this.dispatchNotification(method, params);
      },
      onProtocolError: (message) => {
        this.errorEvents.emit(message);
      },
    });
    const call = (method: string, params: unknown): Promise<unknown> => this.rpc.request(method, params);
    this.subscriptions = new SubscriptionManager(call, (spec, err) => {
      this.errorEvents.emit(`subscription ${spec.topic} failed: ${describe(err)}`);
    });
    const streamEvents: StreamEvents = {
      onOpened: (spec, id) => {
        this.opts.transport.post({ t: 'reset_stream', streamId: id });
        this.streamIdEvents.emit('opened', spec, id);
      },
      onClosed: (spec, id) => {
        this.streamIdEvents.emit('closed', spec, id);
      },
      onError: (spec, err) => {
        this.errorEvents.emit(`stream ${spec.kind} failed: ${describe(err)}`);
        this.streamErrorEvents.emit(spec, err);
      },
    };
    this.streams = new StreamManager(call, this.timers, streamEvents);
    this.unsubscribeTransport = opts.transport.subscribe((msg) => {
      this.onTransport(msg);
    });
  }

  // ---------------------------------------------------------------- state

  get state(): ConnState {
    return this.stateValue;
  }

  /** Server session info from the last successful hello. */
  get session(): HelloResult | null {
    return this.sessionInfo;
  }

  onState(listener: (s: ConnState) => void): () => void {
    return this.stateEvents.on(listener);
  }

  /** Server → client notifications (`doc.patch`, `live.state`, …) with their raw params. */
  onNotification(listener: (method: string, params: unknown) => void): () => void {
    return this.notificationEvents.on(listener);
  }

  /** A fresh document snapshot (initial sync and every resync). */
  onSnapshot(listener: (e: SnapshotEvent) => void): () => void {
    return this.snapshotEvents.on(listener);
  }

  /** Binary frames routed to main (values, meters, audio, telemetry; all kinds when no decoder is attached). */
  onFrame(listener: (f: StreamFrameMsg) => void): () => void {
    return this.frameEvents.on(listener);
  }

  /** Stream ids opened/closed (to retarget decoders, 07 §5.2). */
  onStreamId(listener: (change: 'opened' | 'closed', spec: StreamSpec, streamId: number) => void): () => void {
    return this.streamIdEvents.on(listener);
  }

  /** A stream could not be opened or closed (the error as the engine reported it, e.g. `Busy` for node taps). */
  onStreamError(listener: (spec: StreamSpec, err: unknown) => void): () => void {
    return this.streamErrorEvents.on(listener);
  }

  /** Non-fatal problems (protocol violations, failed subscriptions) for logs and diagnostics. */
  /** The outcome of each reconnect after a session existed (not the first connect). */
  onReconnect(listener: (r: ReconnectReport) => void): () => void {
    return this.reconnectEvents.on(listener);
  }

  get lastReconnect(): ReconnectReport | null {
    return this.lastReconnectValue;
  }

  onError(listener: (message: string) => void): () => void {
    return this.errorEvents.on(listener);
  }

  // ---------------------------------------------------------------- lifecycle

  /** Starts connecting (from idle, auth_required, incompatible or reconnecting). */
  connect(): void {
    if (this.socketOpen || this.stateValue.kind === 'connecting' || this.stateValue.kind === 'handshaking') return;
    this.clearRetry();
    void this.startAttempt();
  }

  /** Retry immediately while reconnecting (e.g. the browser came back online). */
  retryNow(): void {
    if (this.stateValue.kind === 'reconnecting') this.connect();
  }

  /** Closes the connection and stays idle; unacknowledged commands are rejected. */
  disconnect(): void {
    this.clearRetry();
    this.stopPing();
    this.clearHelloTimer();
    if (this.socketOpen) void this.rpc.request('session.bye', {}, { timeoutMs: 500 }).catch(() => undefined);
    this.connGen++;
    this.setState({ kind: 'idle' });
    this.opts.transport.post({ t: 'close', code: 1000, reason: 'client disconnect' });
    this.socketOpen = false;
    this.sessionInfo = null;
    this.rpc.failAll('disconnected');
    this.rejectUnacked('disconnected');
    this.subscriptions.disconnected();
    this.subscriptions.sessionLost();
    this.streams.disconnected();
    this.streams.sessionLost();
  }

  /** Stops everything and detaches from the transport. */
  dispose(): void {
    this.disconnect();
    this.unsubscribeTransport();
  }

  /**
   * Web pairing (07 §2.3): exchanges the code for a device token, stores it and
   * connects. Throws `PairingError` (the state stays `auth_required`).
   */
  async pair(code: string, deviceName: string): Promise<void> {
    const store = this.opts.tokens;
    if (store === undefined) throw new Error('pairing needs a token store');
    const token = await pairDevice(this.opts.url, code, deviceName, this.opts.fetch);
    await store.save(token);
    this.attempt = 0;
    this.connect();
  }

  /** Provide a token (desktop/`token` mode) and connect. */
  async useToken(token: string): Promise<void> {
    const store = this.opts.tokens;
    if (store === undefined) throw new Error('token mode needs a token store');
    await store.save(token);
    this.attempt = 0;
    this.connect();
  }

  // ---------------------------------------------------------------- requests

  private get handshaken(): boolean {
    const k = this.stateValue.kind;
    return this.socketOpen && (k === 'live' || k === 'syncing' || k === 'resyncing');
  }

  /** A JSON-RPC request. Refused with `NotConnected` unless the session is established. */
  request(method: string, params: unknown, options?: RequestOptions): Promise<unknown> {
    if (!this.handshaken) {
      return Promise.reject(LuxRpcError.client('NotConnected', `${method}: not connected`, method));
    }
    return this.rpc.request(method, params, options);
  }

  /** A JSON-RPC notification (fire-and-forget). Dropped (returns false) unless live. */
  notify(method: string, params: unknown): boolean {
    if (this.stateValue.kind !== 'live' || !this.socketOpen) return false;
    return this.rpc.notify(method, params);
  }

  /**
   * `cmd.apply` with a fresh envelope `seq` (01 §6.3). Returns the seq
   * synchronously (for the pending overlay) and the result promise.
   */
  apply(envelope: Omit<CommandEnvelope, 'seq'>): { readonly seq: number; readonly result: Promise<ApplyResult> } {
    const seq = this.nextSeq++;
    const full: CommandEnvelope = { ...envelope, seq };
    if (!this.handshaken) {
      return {
        seq,
        result: Promise.reject(
          LuxRpcError.client('NotConnected', 'Not connected to the engine: the edit was not sent.', 'cmd.apply'),
        ),
      };
    }
    const result = new Promise<ApplyResult>((resolve, reject) => {
      const u: Unacked = { envelope: full, resolve, reject, sent: false };
      this.unacked.set(seq, u);
      this.sendUnacked(u);
    });
    return { seq, result };
  }

  /** Subscribe to a topic for as long as the returned function is not called (07 §4.2). */
  subscribe(spec: SubSpec): () => void {
    return this.subscriptions.acquire(spec);
  }

  /** Open (or share) a binary stream (07 §5.1). */
  openStream(spec: StreamSpec, listener?: FrameListener): ManagedStreamLease {
    return this.streams.acquire(spec, listener);
  }

  /**
   * Re-synchronizes the document (gap detected by the state layer, 07 §4.4).
   * No-op unless live; concurrent requests coalesce.
   */
  resync(reason: ResyncReason): void {
    if (this.stateValue.kind !== 'live' || this.resyncInFlight) return;
    const gen = this.connGen;
    this.resyncInFlight = true;
    this.bufferedPatches = [];
    this.setState({ kind: 'resyncing', reason });
    void this.fetchSnapshot(reason, gen)
      .then((ok) => {
        if (ok && gen === this.connGen) this.goLive();
      })
      .finally(() => {
        this.resyncInFlight = false;
      });
  }

  // ---------------------------------------------------------------- internals

  private setState(s: ConnState): void {
    this.stateValue = s;
    this.stateEvents.emit(s);
  }

  private async startAttempt(): Promise<void> {
    const gen = ++this.connGen;
    this.attempt++;
    if (this.opts.authMode !== 'none') {
      const token = await this.loadToken();
      if (gen !== this.connGen) return;
      if (token === null) {
        this.setState({ kind: 'auth_required', method: this.opts.authMode === 'pairing' ? 'pairing' : 'token' });
        return;
      }
    }
    this.setState({ kind: 'connecting', attempt: this.attempt });
    this.opts.transport.post({ t: 'connect', url: this.opts.url });
  }

  /** The stored token, else one the store can obtain without the user (`TokenStore.acquire`). */
  private async loadToken(): Promise<string | null> {
    try {
      await this.tokenReset;
      const stored = (await this.opts.tokens?.load()) ?? null;
      if (stored !== null) return stored;
      return (await this.opts.tokens?.acquire?.()) ?? null;
    } catch (err) {
      this.errorEvents.emit(`token store failed: ${describe(err)}`);
      return null;
    }
  }

  private onTransport(msg: NetToMain): void {
    switch (msg.t) {
      case 'open':
        if (this.stateValue.kind !== 'connecting') return;
        this.socketOpen = true;
        void this.handshake(this.connGen);
        return;
      case 'text':
        this.rpc.handleText(msg.data);
        return;
      case 'frame':
        this.streams.dispatch(msg);
        this.frameEvents.emit(msg);
        return;
      case 'close':
        this.onSocketClosed(msg.code, msg.reason);
        return;
      case 'binary_error':
        this.errorEvents.emit(`binary frame rejected: ${msg.error}`);
        return;
      case 'error':
        this.errorEvents.emit(msg.message);
        return;
      case 'send_failed':
      case 'stats':
        return;
    }
  }

  private async handshake(gen: number): Promise<void> {
    this.setState({ kind: 'handshaking' });
    let auth: HelloAuth | undefined;
    if (this.opts.authMode !== 'none') {
      const token = await this.loadToken();
      if (gen !== this.connGen) return;
      if (token === null) {
        this.setState({ kind: 'auth_required', method: this.opts.authMode === 'pairing' ? 'pairing' : 'token' });
        this.closeSocket(4401, 'no credentials');
        return;
      }
      auth = { token };
    }
    const prev = this.sessionInfo;
    const rev = this.opts.docRev();
    const resumable =
      prev !== null && rev !== null && this.timers.now() - this.lastSessionAliveAt <= this.sessionRetention;
    const params: HelloParams = {
      protocol: PROTOCOL,
      client: this.opts.client,
      ...(auth === undefined ? {} : { auth }),
      ...(resumable ? { resume: { session: prev.session, last_seq: this.nextSeq - 1, doc_rev: rev } } : {}),
      features: [...CLIENT_FEATURES],
    };
    this.helloTimer = this.timers.setTimeout(() => {
      this.helloTimer = null;
      if (gen === this.connGen && this.stateValue.kind === 'handshaking') {
        this.errorEvents.emit('session.hello timed out');
        this.closeSocket(4000, 'hello timeout');
      }
    }, this.opts.helloTimeoutMs ?? 5000);
    let result: unknown;
    try {
      result = await this.rpc.request('session.hello', params, { timeoutMs: 0 });
    } catch (err) {
      this.clearHelloTimer();
      if (gen !== this.connGen) return;
      this.onHelloError(err);
      return;
    }
    this.clearHelloTimer();
    if (gen !== this.connGen) return;
    if (!isHelloResult(result)) {
      this.errorEvents.emit('session.hello: malformed result');
      this.closeSocket(4000, 'bad hello');
      return;
    }
    if (result.protocol.major !== PROTOCOL.major) {
      this.terminal({ kind: 'incompatible', serverMajors: [result.protocol.major] });
      return;
    }
    const resumed = resumable && result.resume === 'ok';
    // A new session may be a restarted engine whose MonoNs origin moved: re-estimate the clock.
    if (!resumed) this.clock.reset();
    this.sessionInfo = result;
    this.epoch = result.show_epoch;
    this.attempt = 0;
    this.lastSessionAliveAt = this.timers.now();
    this.startPing(gen);

    const wall = this.opts.wallClock ?? Date.now;
    if (resumed) {
      // The engine replays missed patches and re-establishes subscriptions and streams (01 §10.9).
      this.subscriptions.resumed();
      this.streams.resumed();
      this.goLive();
      const pending = [...this.unacked.values()].filter((u) => !u.sent);
      for (const u of this.unacked.values()) this.sendUnacked(u);
      this.report({
        outcome: 'resumed',
        at: wall(),
        replayedPatches: Math.max(0, result.doc_rev - rev),
        retransmitted: pending.length,
      });
      return;
    }

    // New server session: everything client-side that referenced the old one is void.
    this.subscriptions.sessionLost();
    this.streams.sessionLost();
    const rejected = this.unacked.size;
    this.rejectUnacked('the session could not be resumed; the document was re-synchronized');
    const lostSession = prev !== null;
    const reason: 'initial' | ResyncReason = resumable ? 'resume_failed' : 'initial';
    this.bufferedPatches = [];
    if (reason === 'initial') this.setState({ kind: 'syncing', phase: 'subscriptions' });
    else this.setState({ kind: 'resyncing', reason: 'resume_failed' });
    await this.subscriptions.establishAll();
    if (gen !== this.connGen) return;
    if (reason === 'initial') this.setState({ kind: 'syncing', phase: 'snapshot' });
    if (!(await this.fetchSnapshot(reason, gen))) return;
    if (reason === 'initial') this.setState({ kind: 'syncing', phase: 'streams' });
    await this.streams.establishAll();
    if (gen !== this.connGen) return;
    this.goLive();
    if (lostSession)
      this.report({ outcome: 'resynced', at: wall(), reason: resumable ? 'session_expired' : 'too_late', rejected });
  }

  private report(r: ReconnectReport): void {
    this.lastReconnectValue = r;
    this.reconnectEvents.emit(r);
  }

  private onHelloError(err: unknown): void {
    if (err instanceof LuxRpcError) {
      if (err.code === LUX_ERROR_CODES.Unauthorized) {
        // The stored token was refused (rotated / revoked, or a session token of an engine
        // that restarted): forget it. A store that can obtain a new one without the user gets
        // one more attempt per refusal streak; otherwise pairing is offered.
        if (this.opts.authMode === 'pairing') {
          const tokens = this.opts.tokens;
          this.tokenReset = (tokens?.clear() ?? Promise.resolve()).catch(() => undefined);
          if (tokens?.acquire !== undefined && !this.reacquired) {
            // Close: the reconnect (after the usual backoff) loads → acquires a new token.
            this.reacquired = true;
            this.closeSocket(4401, 'credential refused');
            return;
          }
        }
        this.terminal({ kind: 'auth_required', method: this.opts.authMode === 'pairing' ? 'pairing' : 'token' });
        return;
      }
      if (err.code === LUX_ERROR_CODES.VersionMismatch) {
        this.terminal({ kind: 'incompatible', serverMajors: err.supportedMajors });
        return;
      }
      if (err.code === CLIENT_ERROR_CODES.Disconnected) return; // the close handler reconnects
    }
    this.errorEvents.emit(`session.hello failed: ${describe(err)}`);
    this.closeSocket(4000, 'hello failed');
  }

  /** Enters a terminal state (no reconnect until `connect()`), closing the socket. */
  private terminal(s: ConnState): void {
    this.connGen++;
    this.stopPing();
    this.clearRetry();
    this.sessionInfo = null;
    this.setState(s);
    this.closeSocket(1000, s.kind);
    this.rpc.failAll(s.kind);
    this.rejectUnacked(s.kind);
  }

  private async fetchSnapshot(reason: 'initial' | ResyncReason, gen: number): Promise<boolean> {
    let res: unknown;
    try {
      res = await this.rpc.request('doc.snapshot', {}, { timeoutMs: this.opts.snapshotTimeoutMs ?? 60_000 });
    } catch (err) {
      if (gen === this.connGen) {
        this.errorEvents.emit(`doc.snapshot failed: ${describe(err)}`);
        this.closeSocket(4000, 'snapshot failed');
      }
      return false;
    }
    if (gen !== this.connGen) return false;
    if (!isDocSnapshotResult(res)) {
      this.errorEvents.emit('doc.snapshot: malformed result');
      this.closeSocket(4000, 'bad snapshot');
      return false;
    }
    this.snapshotEvents.emit({ rev: res.rev, doc: res.doc, reason });
    const buffered = this.bufferedPatches ?? [];
    this.bufferedPatches = null;
    for (const p of buffered) this.notificationEvents.emit('doc.patch', p);
    return true;
  }

  private goLive(): void {
    this.bufferedPatches = null;
    this.reacquired = false;
    this.setState({
      kind: 'live',
      rev: this.opts.docRev() ?? this.sessionInfo?.doc_rev ?? 0,
      epoch: this.epoch,
      rttMs: this.rttMs,
    });
  }

  private dispatchNotification(method: string, params: unknown): void {
    if (method === 'doc.patch' && this.bufferedPatches !== null) {
      this.bufferedPatches.push(params);
      return;
    }
    if (method === 'doc.reset') {
      if (isDocResetMsg(params)) {
        this.notificationEvents.emit(method, params);
        this.resync(params.reason === 'lag' ? 'lag' : 'reset');
      } else {
        this.errorEvents.emit('doc.reset: malformed params');
      }
      return;
    }
    // The engine ended a stream (A2 deviation 12): its leases end with the reason, then the
    // notification goes on to the listeners (node taps read it too).
    if (method === 'stream.closed' && isStreamClosedMsg(params)) this.streams.endedByEngine(params);
    if (method === 'engine.status' && isRecord(params)) {
      const e = params['epoch'];
      if (typeof e === 'number' && e !== this.epoch) {
        this.epoch = e;
        if (this.stateValue.kind === 'live') this.setState({ ...this.stateValue, epoch: e });
      }
    }
    this.notificationEvents.emit(method, params);
  }

  private sendUnacked(u: Unacked): void {
    u.sent = true;
    const gen = this.connGen;
    this.rpc.request('cmd.apply', u.envelope).then(
      (res) => {
        this.unacked.delete(u.envelope.seq);
        if (isApplyResult(res)) u.resolve(res);
        else u.reject(LuxRpcError.client('ProtocolViolation', 'cmd.apply: malformed result', 'cmd.apply'));
      },
      (err: unknown) => {
        const e =
          err instanceof LuxRpcError ? err : LuxRpcError.client('ProtocolViolation', describe(err), 'cmd.apply');
        // Lost with the connection: keep it for retransmission after resume (same seq).
        if (e.kind === 'Disconnected' || (e.kind === 'NotConnected' && gen !== this.connGen)) {
          u.sent = false;
          return;
        }
        // Timeouts included: the outcome is unknown and the pending overlay reconciles with `doc.get`
        // (07 §4.5); engine rejections carry the LuxError for the inline error.
        this.unacked.delete(u.envelope.seq);
        u.reject(e);
      },
    );
  }

  private rejectUnacked(reason: string): void {
    const all = [...this.unacked.values()];
    this.unacked.clear();
    for (const u of all) u.reject(LuxRpcError.client('Disconnected', reason, 'cmd.apply'));
  }

  private onSocketClosed(code: number, reason: string): void {
    const wasOpen = this.socketOpen;
    this.socketOpen = false;
    this.clearHelloTimer();
    this.stopPing();
    const k = this.stateValue.kind;
    if (k === 'live' || k === 'syncing' || k === 'resyncing') this.lastSessionAliveAt = this.timers.now();
    this.connGen++;
    this.rpc.failAll(`connection closed (${code}${reason === '' ? '' : ` ${reason}`})`);
    this.subscriptions.disconnected();
    this.streams.disconnected();
    this.bufferedPatches = null;
    this.resyncInFlight = false;
    if (k === 'idle' || k === 'auth_required' || k === 'incompatible') return;
    if (code === CLOSE_VERSION_MISMATCH) {
      this.terminal({ kind: 'incompatible', serverMajors: [] });
      return;
    }
    if (!wasOpen && k !== 'connecting') return;
    const now = this.timers.now();
    const resumable = this.sessionInfo !== null && now - this.lastSessionAliveAt <= this.sessionRetention;
    const delay = backoffDelay(this.attempt + 1, this.random, this.opts.backoff ?? DEFAULT_BACKOFF);
    this.setState({ kind: 'reconnecting', since: now, attempt: this.attempt + 1, resumable });
    this.clearRetry();
    this.retryTimer = this.timers.setTimeout(() => {
      this.retryTimer = null;
      void this.startAttempt();
    }, delay);
  }

  private get sessionRetention(): number {
    return this.opts.sessionRetentionMs ?? 60_000;
  }

  private closeSocket(code: number, reason: string): void {
    this.opts.transport.post({ t: 'close', code, reason });
  }

  private startPing(gen: number): void {
    this.stopPing();
    const interval = this.opts.pingIntervalMs ?? 2000;
    const tick = (): void => {
      if (gen !== this.connGen) return;
      void this.ping(gen);
      this.pingTimer = this.timers.setTimeout(tick, interval);
    };
    tick();
  }

  private async ping(gen: number): Promise<void> {
    const t0 = this.timers.now();
    let res: unknown;
    try {
      res = await this.rpc.request('sys.ping', { t: t0 }, { timeoutMs: 10_000 });
    } catch {
      return;
    }
    if (gen !== this.connGen || !isPingResult(res)) return;
    const t1 = this.timers.now();
    this.clock.update({ t0, t1, serverNs: res.server_ns });
    this.lastSessionAliveAt = t1;
    const rtt = Math.round((t1 - t0) * 10) / 10;
    if (rtt !== this.rttMs) {
      this.rttMs = rtt;
      if (this.stateValue.kind === 'live') this.setState({ ...this.stateValue, rttMs: rtt });
    }
  }

  private stopPing(): void {
    if (this.pingTimer !== null) {
      this.timers.clearTimeout(this.pingTimer);
      this.pingTimer = null;
    }
  }

  private clearRetry(): void {
    if (this.retryTimer !== null) {
      this.timers.clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }

  private clearHelloTimer(): void {
    if (this.helloTimer !== null) {
      this.timers.clearTimeout(this.helloTimer);
      this.helloTimer = null;
    }
  }
}

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}
