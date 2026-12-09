/**
 * In-process fake engine (07 §27.4 `tests/mock-engine`) that follows the M1
 * engine's wire behaviour (`lux-api` + `lux-engine` + `lux-commands`), typed
 * with the generated protocol types (`src/gen/proto.ts`):
 *
 * - `session.hello` (token auth, version check, resume with a patch ring and
 *   session retention), `session.set/bye`, `sys.ping`;
 * - `doc.snapshot/get`, `cmd.apply` (`set` commands, per-session seq dedupe,
 *   one undo entry per batch unless `undo: "skip"`), `doc.patch` with
 *   `origin.seq` only to the originator, client ids from 2 (1 is REST);
 * - `undo/redo/history.list/history.jump` (`lux-commands` undo stack:
 *   "Undo …"/"Redo …" patch labels, list = redo stack then entries newest first);
 * - `gesture.begin/end` (`GestureTable`: live parameter paths resolved to
 *   document paths, preemption, commit = one `set` per changed path in ONE
 *   undo entry, reply = the `ApplyResult`), `live.set/release`;
 * - `project.new/open/save/save_as/recover` over an in-memory "disk";
 *   opening replaces the document, restarts revs at 0, clears history and
 *   sends `doc.reset {reason: "project_open"}` like `service/control.rs`;
 * - topics with the hub's "current value on subscribe" (`engine.status`,
 *   `history.changed`, `live.state`, `ctl.slots`, `health`, `devices`);
 * - `transport.*`, `output.arm/disarm/blackout`, `panic`;
 * - `stream.open/close/update` with test-emitted LXB1 frames.
 *
 * It plugs into the real net core via {@link MockEngine.socketFactory}, so tests
 * exercise `createNetCore` + `EngineClient` + the state layer end to end.
 * Delivery is asynchronous (microtasks) in both directions, like a socket.
 * Test controls: drop connections, refuse connects, hold responses, inject
 * patches / resets / binary frames, override method handlers.
 */

import {
  type ApplyResult,
  type ClientKind,
  type CtlSlotsMsg,
  type DocPatch,
  type DocResetMsg,
  type DocSnapshotResult,
  type EngineStatus,
  type GestureBeginResult,
  type Health,
  type HelloResult,
  type HistoryChangedMsg,
  type HistoryItem,
  type LiveStateMsg,
  type Origin,
  type PatchOp,
  type PatchOrigin,
  type PingResult,
  type ProtocolVersion,
  type ResumeOutcome,
  type SaveReport,
  type SessionMode,
  type SocketFactory,
  type SocketLike,
  type StreamOpenResult,
  type SubRef,
  type Topic,
  type TransportSnap,
  type UndoResult,
} from '@/net';
import { type NodeTapStall, type NodeTapStallCause } from '@/gen/proto';

import { convertLive, type DocBinding, docBindingOf, demoDocument, emptyDocument, liveSlotsOf } from './demoProject';
import { encodeMessage, encodeValuesPayload, KIND, type ValuesEntry } from './lxb1Encoder';
import { expandPatchCommand, MockPatchService, PatchError } from './mockPatch';
import { expandMixerCommand, metersOf } from './mockMixer';
import { expandStageCommand, stageBufferMap, stageGeometry, stagePointsCsv, touchesLayout } from './mockStage';
import { expandGraphCommand } from './mockGraph';
import { expandProjectNodePresetCommand, nodeTapPath, telemetryFramesPayload, telemetryLayout } from './mockNodeEditor';
import { BUSY_CODE, BUSY_DATA, graphQuery, tapFramePayload, tapSlotsFull } from './mockGraphApi';
import { MockShaders, type MockShaderState, reflectShader } from './mockShader';
import { trackTapMessages } from './mockTrackTaps';

type Json = unknown;

/** A `doc.patch` as kept in the resume ring. */
export type MockPatch = DocPatch;

interface Sub {
  readonly topic: Topic;
}

interface Session {
  readonly id: string;
  readonly clientId: number;
  readonly kind: ClientKind;
  user: string | null;
  readonly dedupe: Map<number, ApplyResult>;
  /** Granted permissions (01 §15.2); fixed at hello. */
  readonly permissions: readonly string[];
  readonly subs: Map<number, Sub>;
  readonly streams: Map<number, { kind: string; params: unknown; forceKeyframes: number }>;
  conn: Conn | null;
  disconnectedAt: number | null;
  mode: SessionMode;
}

export interface ReceivedMessage {
  readonly method: string;
  readonly params: unknown;
  readonly id: number | string | null;
}

export class Conn {
  session: Session | null = null;
  helloDone = false;
  open = true;
  readonly received: ReceivedMessage[] = [];
  readonly socket: MockSocket;
  constructor(socket: MockSocket) {
    this.socket = socket;
  }
}

/** The client side of a mock connection. */
export class MockSocket implements SocketLike {
  binaryType: BinaryType = 'blob';
  readyState = 0;
  protocol = '';
  onopen: ((ev: Event) => unknown) | null = null;
  onmessage: ((ev: MessageEvent<unknown>) => unknown) | null = null;
  onclose: ((ev: CloseEvent) => unknown) | null = null;
  onerror: ((ev: Event) => unknown) | null = null;
  conn: Conn | null = null;
  private readonly engine: MockEngine;
  readonly url: string;

  constructor(engine: MockEngine, url: string) {
    this.engine = engine;
    this.url = url;
  }

  send(data: string): void {
    if (this.readyState !== 1) throw new Error('send on a socket that is not open');
    const c = this.conn;
    queueMicrotask(() => {
      if (c?.open === true) this.engine.receive(c, data);
    });
  }

  close(code = 1000, reason = ''): void {
    if (this.readyState >= 2) return;
    this.readyState = 2;
    const c = this.conn;
    queueMicrotask(() => {
      if (c !== null) this.engine.connClosed(c);
      this.deliverClose(code, reason, true);
    });
  }

  /** Server-initiated close / network drop. */
  deliverClose(code: number, reason: string, wasClean: boolean): void {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.(new CloseEvent('close', { code, reason, wasClean }));
  }

  deliverText(text: string): void {
    if (this.readyState !== 1) return;
    this.onmessage?.(new MessageEvent('message', { data: text }));
  }

  deliverBinary(buf: ArrayBuffer): void {
    if (this.readyState !== 1) return;
    this.onmessage?.(new MessageEvent('message', { data: buf }));
  }
}

/** A project "on disk" (the in-memory store `project.open` reads and `project.save` writes). */
export interface MockProjectFile {
  readonly name: string;
  readonly doc: Record<string, Json>;
  /** An autosave newer than the save exists (06 §19.4): `project.open` reports `recovery_available`. */
  readonly autosave?: Record<string, Json>;
  /** Locked by another engine: opens read-only. */
  readonly locked?: boolean;
}

export interface MockEngineOptions {
  /** Required token; null = `auth.mode = "none"`. */
  readonly token?: string | null;
  /** The open project's document (default: {@link demoDocument}). */
  readonly doc?: Record<string, Json>;
  /** The open project's location (default `/shows/Demo Show`; null = an untitled document). */
  readonly projectPath?: string | null;
  /** Further projects on the engine's disk, by path. */
  readonly projects?: Readonly<Record<string, MockProjectFile>>;
  readonly now?: () => number;
  /** Wall clock for `HistoryItem.at_ms` (default `Date.now`). */
  readonly wallClock?: () => number;
  readonly sessionRetentionMs?: number;
  /**
   * Gesture grace after a disconnect (01 §10.7: 2 s). Open gestures of a dropped
   * session hold their live values this long, then finish without commit; a resume
   * inside the grace keeps them. 0 finishes them at once.
   */
  readonly gestureGraceMs?: number;
  /**
   * A freshly opened `values` stream first reports every slot (the engine's
   * Control tick does so within a frame). Off by default so unit tests count
   * only the frames they emit.
   */
  readonly valuesOnOpen?: boolean;
  /**
   * Track taps strobe (clip posters, C1 §6.1): frame `seq` of a track tap is lit only when
   * `seq % period < on`, the rest are black, like the off phase of a strobing clip.
   */
  readonly trackStrobe?: { readonly period: number; readonly on: number };
  /** Patch history ring size in revs (01 §10.9: 2 000). */
  readonly ringSize?: number;
  readonly serverMinor?: number;
  readonly supportedMajors?: readonly number[];
  readonly permissions?: readonly string[];
  /** Negotiable features the engine advertises (default: all the mock serves). */
  readonly features?: readonly string[];
}

export type MethodHandler = (params: unknown, conn: Conn) => Json;

/** A `LuxError` reply (`{code, message, data: {code: <variant>, …}}`, 01 §21). */
export class RpcFailure extends Error {
  readonly code: number;
  readonly data: Json;
  constructor(code: number, message: string, data: Json) {
    super(message);
    this.code = code;
    this.data = data;
  }

  static invalidParams(message: string): RpcFailure {
    return new RpcFailure(-32602, `invalid params: ${message}`, { code: 'InvalidParams', message, path: null });
  }

  static invalidRequest(message: string): RpcFailure {
    return new RpcFailure(-32600, `invalid request: ${message}`, { code: 'InvalidRequest', message });
  }

  static notFound(what: string, id: string): RpcFailure {
    return new RpcFailure(-32004, `not found: ${what} ${id}`, { code: 'NotFound', what, id });
  }

  static forbidden(permission: string): RpcFailure {
    return new RpcFailure(-32002, `forbidden: ${permission}`, { code: 'Forbidden', permission });
  }
}

function isRec(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function clone<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

function pointerTokens(p: string): string[] {
  return p === ''
    ? []
    : p
        .slice(1)
        .split('/')
        .map((t) => t.replace(/~1/g, '/').replace(/~0/g, '~'));
}

/** `gesture` is a `u64` on the wire; anything else is rejected like serde would. */
function gestureIdOf(p: Record<string, unknown>): number {
  const g = p['gesture'];
  if (typeof g !== 'number' || !Number.isSafeInteger(g) || g < 0)
    throw RpcFailure.invalidParams('gesture must be a u64');
  return g;
}

/** `Command::batch_label` for `set` batches: "Set opacity", "Set 2 opacities", "Set opacity + 1 more". */
export function setBatchLabel(paths: readonly string[]): string {
  const noun = (p: string): string => {
    const keys = pointerTokens(p).filter((k) => !/^\d+$/.test(k));
    // Ids are ULIDs in the engine; the mock's ids are short (`t1`, `c1`): skip those too.
    const named = [...keys].reverse().find((k) => !/^[a-z]\d+$/.test(k) && !/^[0-9A-HJKMNP-TV-Z]{26}$/.test(k));
    return named ?? 'value';
  };
  const first = paths[0];
  if (first === undefined) return 'Edit';
  if (paths.length === 1) return `Set ${noun(first)}`;
  const n = noun(first);
  if (paths.every((p) => noun(p) === n))
    return `Set ${String(paths.length)} ${n.endsWith('y') ? `${n.slice(0, -1)}ies` : `${n}s`}`;
  return `Set ${n} + ${String(paths.length - 1)} more`;
}

interface UndoEntry {
  readonly id: number;
  readonly label: string;
  readonly origin: Origin;
  readonly at: number;
  /** Mutable so a gesture's grouped commands coalesce into one entry. */
  readonly forward: PatchOp[];
  readonly inverse: PatchOp[];
}

interface OpenGesture {
  readonly client: number;
  readonly gesture: number;
  readonly paths: { readonly live: string; readonly binding: DocBinding; readonly begin: Json }[];
}

const FIRST_CLIENT_ID = 2;
const DEFAULT_PROJECT = '/shows/Demo Show';
const DEFAULT_PERMISSIONS = [
  'doc.read',
  'doc.edit',
  'live.mix',
  'live.transport',
  'live.output',
  'project.open',
  'project.save',
  // Perform / Show (design agent): clip launch and the show lock (admin).
  'live.launch',
  'sys.config',
];

/** Features the mock serves (01 §10.2); `meters.v1` / `clips.v1` back the Perform views (design agent). */
const DEFAULT_FEATURES = [
  'patches.v1',
  'binary.v1',
  'meters.v1',
  'clips.v1',
  // M1c-C1 node editor (nodeeditor agent, mockNodeEditor.ts).
  'graph.at.v1',
  'graph.materialize.v1',
  'node_presets.v1',
  'telemetry.frames.v1',
  'stream.closed.v1',
];

export class MockEngine {
  doc: Record<string, Json>;
  rev = 0;
  epoch = 1;
  readonly ring: MockPatch[] = [];
  readonly sessions = new Map<string, Session>();
  readonly conns = new Set<Conn>();
  readonly sockets: MockSocket[] = [];
  /** Handlers that replace the built-in ones (tests). */
  readonly overrides = new Map<string, MethodHandler>();
  /** Methods whose responses are held until {@link releaseHeld}. */
  readonly hold = new Set<string>();
  /** `sys.ping` replies are sent this many ms late (0: at once), so a test can set the RTT. */
  pingDelayMs = 0;
  refuseConnections = false;
  token: string | null;
  /** Live overrides by parameter path. */
  readonly live = new Map<string, Json>();
  /** The engine's disk. */
  readonly files = new Map<string, MockProjectFile>();
  /** The open project's location (null: untitled). */
  projectPath: string | null;
  readOnly = false;
  /** Per-client permissions (tests: an operator and an admin on one engine); null = the defaults. */
  permissionsFor: ((clientId: number) => readonly string[] | undefined) | null = null;
  /** Clip transport (B10 emulation): playing slot per track. */
  readonly clipsPlaying = new Map<string, number>();
  /** Latest `presence.set` per client id (07 §6.3). */
  private readonly presence = new Map<number, { readonly mode: string; readonly selection: Json[] }>();
  status: EngineStatus;
  transport: TransportSnap = { playing: false, bpm: 120, beat: 0, at_ns: 0 };
  /** The last `devices` payload (published by the engine's device monitor; tests set it). */
  devices: Json = null;
  /** Power meters published instead of the derived ones (`setPowerMeters`), or null. */
  powerMeters: Json[] | null = null;
  /** Patch mode: R18 queries, guardrails, test-pattern / identify overlays (patch agent). */
  readonly patch = new MockPatchService();
  /** `project.list_recent`, newest first (`recent.rs`: opened, created or saved under a new name). */
  readonly recent: { path: string; name: string; opened_ms: number }[] = [];
  private readonly undoStack: UndoEntry[] = [];
  private readonly redoStack: UndoEntry[] = [];
  private nextEntry = 1;
  /** Open gesture key → the undo entry its grouped commands coalesce into (stage agent). */
  private readonly gestureEntries = new Map<string, number>();
  private stageTopo = 1n;
  private stageGeom = 1n;
  private readonly held: (() => void)[] = [];
  private nextClientId = FIRST_CLIENT_ID;
  private nextSession = 1;
  private nextSub = 1;
  private nextStream = 1;
  private nextSave = 1;
  private readonly gestures = new Map<string, OpenGesture>();
  /** Live path → owning gesture key. */
  private readonly owner = new Map<string, string>();
  private readonly o: MockEngineOptions;
  private readonly now: () => number;
  private readonly wall: () => number;

  constructor(o: MockEngineOptions = {}) {
    this.o = o;
    this.token = o.token === undefined ? 'test-token' : o.token;
    this.doc = clone(o.doc ?? demoDocument());
    this.now = o.now ?? (() => Date.now());
    this.wall = o.wallClock ?? (() => Date.now());
    this.projectPath = o.projectPath === undefined ? DEFAULT_PROJECT : o.projectPath;
    for (const [path, file] of Object.entries(o.projects ?? {})) this.files.set(path, clone(file));
    if (this.projectPath !== null && !this.files.has(this.projectPath))
      this.files.set(this.projectPath, { name: this.projectName(), doc: clone(this.doc) });
    if (this.projectPath !== null)
      this.recent.push({ path: this.projectPath, name: this.projectName(), opened_ms: this.wall() });
    this.status = {
      version: '0.1.0-mock',
      project: this.projectPath,
      doc_rev: 0,
      epoch: this.epoch,
      dirty: false,
      armed: false,
      blackout: false,
      safe_mode: null,
      render_stalled: false,
      compiling: false,
      render_hz: 60,
    };
  }

  readonly socketFactory: SocketFactory = (url) => {
    const s = new MockSocket(this, url);
    this.sockets.push(s);
    queueMicrotask(() => {
      if (this.refuseConnections) {
        s.deliverClose(1006, '', false);
        return;
      }
      const c = new Conn(s);
      s.conn = c;
      this.conns.add(c);
      s.readyState = 1;
      s.protocol = 'luxgraph.v1';
      s.onopen?.(new Event('open'));
    });
    return s;
  };

  // ------------------------------------------------------------ test controls

  /** Shader build states (M1c B3 editor; `mock.setShaderState`). */
  readonly shaders = new MockShaders();

  /**
   * Scripts the build state of a shader node (`ok` clears it) and publishes a
   * `diag` epoch so the Studio refetches `shader.status` / `graph.diagnostics`.
   */
  setShaderState(node: string, state: MockShaderState, diagnostics?: readonly unknown[]): void {
    this.shaders.setState(node, state, diagnostics);
    this.bumpDiag();
  }

  private bumpDiag(): void {
    this.epoch++;
    this.publish('diag', { epoch: this.epoch, rev: this.rev, diagnostics: [] });
  }

  /** Abruptly drops every connection (network loss). */
  dropAll(code = 1006): void {
    for (const c of [...this.conns]) {
      this.connClosed(c);
      c.socket.deliverClose(code, '', false);
    }
  }

  releaseHeld(): void {
    for (const f of this.held.splice(0)) f();
  }

  /** Applies ops as another client's edit (not undoable here) and broadcasts the patch. */
  injectPatch(ops: readonly PatchOp[], origin: PatchOrigin = { client: 999, kind: 'script' }): MockPatch {
    for (const op of ops) this.applyOp(op);
    const patch = this.commitPatch(ops, origin, null);
    this.setStatus({ dirty: true });
    if (ops.some((op) => op.path.startsWith('/stage/power'))) this.publishMeters();
    return patch;
  }

  /** Sends a raw notification to every handshaken connection, subscribed or not. */
  notifyAll(method: string, params: Json): void {
    for (const c of this.conns) if (c.helloDone) this.send(c, { jsonrpc: '2.0', method, params });
  }

  /** Publishes on a topic: only subscribed sessions receive it (`hub.rs` `broadcast`). */
  publish(topic: Topic, params: Json): void {
    for (const s of this.sessions.values()) {
      if (s.conn === null || ![...s.subs.values()].some((x) => x.topic === topic)) continue;
      this.send(s.conn, { jsonrpc: '2.0', method: topic, params });
    }
  }

  /** Sends a `doc.patch` without applying it (for gap / ordering tests). */
  sendRawPatch(p: MockPatch, to?: Conn): void {
    for (const c of to === undefined ? this.conns : [to])
      if (c.helloDone) this.send(c, { jsonrpc: '2.0', method: 'doc.patch', params: p });
  }

  /** `doc.reset` to every `doc.patch` / `doc.reset` subscriber (`hub.rs`); the ring restarts. */
  sendReset(reason: string): void {
    this.ring.length = 0;
    const msg: DocResetMsg = { rev: this.rev, reason };
    for (const s of this.sessions.values()) {
      if (s.conn === null) continue;
      if (![...s.subs.values()].some((x) => x.topic === 'doc.patch' || x.topic === 'doc.reset')) continue;
      this.send(s.conn, { jsonrpc: '2.0', method: 'doc.reset', params: msg });
    }
  }

  sendBinary(msg: Uint8Array, to?: Conn): void {
    for (const c of to === undefined ? this.conns : [to]) {
      const copy = msg.slice().buffer;
      queueMicrotask(() => {
        c.socket.deliverBinary(copy);
      });
    }
  }

  /** Open `node_tap` streams across every session (the engine's preview slots are global). */
  openNodeTaps(): number {
    let n = 0;
    for (const s of this.sessions.values()) for (const st of s.streams.values()) if (st.kind === 'node_tap') n += 1;
    return n;
  }

  /**
   * Reports every open `node_tap` stream of `node` as stalled for `cause` in `engine.status.node_tap_stalls`
   * (what the engine publishes after a second without a sent frame; 01-10), or clears them (`null`).
   */
  stallNodeTap(node: string, cause: NodeTapStallCause | null): void {
    const others = (this.status.node_tap_stalls ?? []).filter((s) => !this.isTapOf(s, node));
    const mine: NodeTapStall[] = [];
    if (cause !== null)
      for (const s of this.sessions.values())
        for (const [id, st] of s.streams)
          if (st.kind === 'node_tap' && (st.params as { node?: unknown } | null)?.node === node)
            mine.push({ client: s.clientId, stream_id: id, cause, since_ms: this.wall() });
    this.setStatus({ node_tap_stalls: [...others, ...mine] });
  }

  private isTapOf(stall: NodeTapStall, node: string): boolean {
    for (const s of this.sessions.values())
      if (s.clientId === stall.client) {
        const st = s.streams.get(stall.stream_id);
        return st?.kind === 'node_tap' && (st.params as { node?: unknown } | null)?.node === node;
      }
    return false;
  }

  /** Emits frame `seq` on every open `telemetry_frames` stream (or only `only`): synthetic per-node costs (X5). */
  emitTelemetryFrames(seq = 0, only?: number): void {
    const layout = telemetryLayout(this.doc, this.epoch);
    for (const c of this.conns) {
      for (const [id, st] of c.session?.streams ?? []) {
        if (st.kind !== 'telemetry_frames' || (only !== undefined && id !== only)) continue;
        this.sendBinary(
          encodeMessage(
            {
              kind: KIND.telemetryFrames,
              flags: 0,
              streamId: id,
              seq,
              epochLo: this.epoch,
              frameTimeNs: 0n,
              chunkIndex: 0,
              chunkCount: 1,
            },
            telemetryFramesPayload(layout, st.params, seq),
          ),
          c,
        );
      }
    }
  }

  /** Emits frame `seq` on every open track-tap `pixels` stream (or only `only`): the track's scoped output. */
  emitTrackTaps(seq = 0, only?: number): void {
    for (const c of this.conns) {
      for (const [id, st] of c.session?.streams ?? []) {
        if (st.kind !== 'pixels' || (only !== undefined && id !== only)) continue;
        const strobe = this.o.trackStrobe;
        const dark = strobe !== undefined && seq % strobe.period >= strobe.on;
        for (const m of trackTapMessages(this.doc, st.params, id, seq, this.epoch, dark) ?? []) this.sendBinary(m, c);
      }
    }
  }

  /** Emits frame `seq` on every open `node_tap` stream (or only stream `only`): deterministic kind-3 images. */
  emitNodeTaps(seq = 0, only?: number): void {
    for (const c of this.conns) {
      for (const [id, st] of c.session?.streams ?? []) {
        if (st.kind !== 'node_tap' || (only !== undefined && id !== only)) continue;
        this.sendBinary(
          encodeMessage(
            {
              kind: KIND.nodeTap,
              flags: 1,
              streamId: id,
              seq,
              epochLo: this.epoch,
              frameTimeNs: 0n,
              chunkIndex: 0,
              chunkCount: 1,
            },
            tapFramePayload(st.params, seq),
          ),
          c,
        );
      }
    }
  }

  /** Emits a `values` frame on every open values stream. */
  emitValues(entries: readonly ValuesEntry[], seq = 0): void {
    const payload = encodeValuesPayload(entries);
    for (const c of this.conns) {
      for (const [id, st] of c.session?.streams ?? []) {
        if (st.kind !== 'values') continue;
        this.sendBinary(
          encodeMessage(
            {
              kind: KIND.values,
              flags: 1,
              streamId: id,
              seq,
              epochLo: this.epoch,
              frameTimeNs: 0n,
              chunkIndex: 0,
              chunkCount: 1,
            },
            payload,
          ),
          c,
        );
      }
    }
  }

  /** Changes the published engine status (sent only when it differs, like `publish_status`). */
  setStatus(patch: Partial<EngineStatus>): void {
    const next: EngineStatus = { ...this.status, ...patch, doc_rev: this.rev, epoch: this.epoch };
    if (JSON.stringify(next) === JSON.stringify(this.status)) return;
    this.status = next;
    this.publish('engine.status', next);
    this.publish('health', this.health());
  }

  /** Publishes device health (`devices` topic; cached for later subscribers). */
  setDevices(payload: Json): void {
    this.devices = payload;
    this.publish('devices', payload);
  }

  /**
   * Publishes these power meters (`MetersMsg.power`, 04 §6.5) instead of the ones derived from
   * `/stage/power` (null: derived again), e.g. a PSU that limits.
   */
  setPowerMeters(power: Json[] | null): void {
    this.powerMeters = power;
    this.publishMeters();
  }

  /** Changes the transport and publishes `live.state`. */
  setTransport(patch: Partial<TransportSnap>): void {
    this.transport = { ...this.transport, ...patch, at_ns: this.now() * 1e6 };
    this.publish('live.state', this.liveState());
  }

  /** Undo stack labels, oldest first. */
  undoLabels(): string[] {
    return this.undoStack.map((e) => e.label);
  }

  connections(): Conn[] {
    return [...this.conns];
  }

  allReceived(method?: string): ReceivedMessage[] {
    const all = this.sockets.flatMap((s) => s.conn?.received ?? []);
    return method === undefined ? all : all.filter((m) => m.method === method);
  }

  getAt(pointer: string): Json {
    let cur: unknown = this.doc;
    for (const t of pointerTokens(pointer)) {
      if (Array.isArray(cur)) cur = cur[Number(t)];
      else if (isRec(cur) && Object.prototype.hasOwnProperty.call(cur, t)) cur = cur[t];
      else return undefined;
    }
    return cur;
  }

  // ------------------------------------------------------------ transport

  receive(c: Conn, text: string): void {
    let msg: unknown;
    try {
      msg = JSON.parse(text);
    } catch {
      this.send(c, { jsonrpc: '2.0', id: null, error: { code: -32700, message: 'parse error' } });
      return;
    }
    for (const m of Array.isArray(msg) ? msg : [msg]) this.dispatch(c, m);
  }

  connClosed(c: Conn): void {
    if (!c.open) return;
    c.open = false;
    this.conns.delete(c);
    if (c.session?.conn === c) {
      c.session.conn = null;
      c.session.disconnectedAt = this.now();
      const session = c.session;
      this.publish('presence', this.presenceMsg());
      const finish = (): void => {
        if (session.conn !== null) return; // resumed within the grace: the gestures carry on
        const touched: string[] = [];
        for (const [key, g] of [...this.gestures])
          if (g.client === session.clientId) {
            this.finishGesture(key, g);
            touched.push(...g.paths.map((d) => d.live));
          }
        // The slots fall back to their document values (reported on the `values` stream).
        if (touched.length > 0) this.publishLive(touched);
      };
      const grace = this.o.gestureGraceMs ?? 0;
      if (grace <= 0) finish();
      else setTimeout(finish, grace);
    }
  }

  private send(c: Conn, msg: Json): void {
    const text = JSON.stringify(msg);
    queueMicrotask(() => {
      if (c.open) c.socket.deliverText(text);
    });
  }

  private dispatch(c: Conn, m: unknown): void {
    if (!isRec(m) || typeof m['method'] !== 'string') return;
    const method = m['method'];
    const id = typeof m['id'] === 'number' || typeof m['id'] === 'string' ? m['id'] : null;
    c.received.push({ method, params: m['params'], id });
    if (!c.helloDone && method !== 'session.hello') {
      if (id !== null)
        this.reply(c, id, () => {
          throw RpcFailure.invalidRequest('hello first');
        });
      return;
    }
    const run = (): Json => {
      const o = this.overrides.get(method);
      if (o !== undefined) return o(m['params'], c);
      return this.handle(method, m['params'], c);
    };
    if (id === null) {
      try {
        run();
      } catch (err) {
        // Notification-style requests report failures as `client.error` (01 §10.3).
        if (err instanceof RpcFailure && c.session !== null) {
          const p = isRec(m['params']) ? m['params'] : {};
          this.send(c, {
            jsonrpc: '2.0',
            method: 'client.error',
            params: { method, path: typeof p['path'] === 'string' ? p['path'] : null, error: err.data },
          });
        }
      }
      return;
    }
    if (this.hold.has(method))
      this.held.push(() => {
        this.reply(c, id, run);
      });
    else if (method === 'sys.ping' && this.pingDelayMs > 0)
      setTimeout(() => {
        this.reply(c, id, run);
      }, this.pingDelayMs);
    else this.reply(c, id, run);
  }

  private reply(c: Conn, id: number | string, run: () => Json): void {
    try {
      const result = run();
      this.send(c, { jsonrpc: '2.0', id, result });
    } catch (err) {
      if (err instanceof RpcFailure)
        this.send(c, { jsonrpc: '2.0', id, error: { code: err.code, message: err.message, data: err.data } });
      else
        this.send(c, {
          jsonrpc: '2.0',
          id,
          error: {
            code: -32603,
            message: String(err),
            data: { code: 'Internal', message: String(err), incident: '0' },
          },
        });
    }
  }

  // ------------------------------------------------------------ methods

  private handle(method: string, params: unknown, c: Conn): Json {
    const p = isRec(params) ? params : {};
    switch (method) {
      case 'session.hello':
        return this.hello(p, c);
      case 'session.bye':
        return {};
      case 'session.set': {
        const s = this.sessionOf(c);
        if (p['mode'] === 'edit' || p['mode'] === 'show') s.mode = p['mode'];
        if (typeof p['name'] === 'string') s.user = p['name'];
        this.publish('presence', this.presenceMsg());
        return {};
      }
      case 'sys.ping': {
        const r: PingResult = { t: typeof p['t'] === 'number' ? p['t'] : null, server_ns: this.now() * 1e6 + 5e9 };
        return r;
      }
      case 'doc.snapshot': {
        const r: DocSnapshotResult = { rev: this.rev, doc: clone(this.doc) };
        return r;
      }
      case 'doc.get':
        return { rev: this.rev, value: this.getAt(typeof p['path'] === 'string' ? p['path'] : '') };
      case 'cmd.apply':
        this.checkShowLock(c);
        return this.apply(p, c);
      case 'undo':
        this.checkShowLock(c);
        return this.undo(this.originOf(c));
      case 'redo':
        this.checkShowLock(c);
        return this.redo(this.originOf(c));
      case 'history.list':
        return this.historyList(typeof p['limit'] === 'number' ? p['limit'] : 100);
      case 'history.jump':
        this.checkShowLock(c);
        return this.historyJump(Number(p['entry']), this.originOf(c));
      case 'sub.add':
        return this.subAdd(p, c);
      case 'sub.remove': {
        if (!this.sessionOf(c).subs.delete(Number(p['sub'])))
          throw RpcFailure.notFound('subscription', String(p['sub']));
        return {};
      }
      case 'stream.open': {
        // Node taps share the engine-wide preview slots (panels agent, mockGraphApi.ts).
        if (p['kind'] === 'node_tap' && tapSlotsFull(this.openNodeTaps()))
          throw new RpcFailure(BUSY_CODE, 'busy: every preview slot is in use', BUSY_DATA);
        const id = this.nextStream++;
        this.sessionOf(c).streams.set(id, { kind: String(p['kind']), params: p['params'], forceKeyframes: 0 });
        // After the reply: the client knows the stream id before the first frame.
        if (p['kind'] === 'node_tap')
          setTimeout(() => {
            this.emitNodeTaps(0, id);
          }, 0);
        if (p['kind'] === 'telemetry_frames')
          setTimeout(() => {
            this.emitTelemetryFrames(0, id);
          }, 0);
        // Track taps (clip thumbnails, polish agent): a few frames of the track's output after the
        // reply, so the Studio's decoder has its thumbnail layout before one of them arrives.
        // (Other pixel streams get nothing: `trackTapMessages` answers only track taps.)
        if (p['kind'] === 'pixels')
          for (const [i, delay] of [0, 120, 400].entries())
            setTimeout(() => {
              this.emitTrackTaps(i, id);
            }, delay);
        if (p['kind'] === 'values' && this.o.valuesOnOpen === true)
          setTimeout(() => {
            this.emitAllValues();
          }, 0);
        const r: StreamOpenResult = { stream_id: id };
        return r;
      }
      case 'stream.close': {
        if (!this.sessionOf(c).streams.delete(Number(p['stream_id'])))
          throw RpcFailure.notFound('stream', String(p['stream_id']));
        return {};
      }
      case 'stream.update': {
        const st = this.sessionOf(c).streams.get(Number(p['stream_id']));
        if (st === undefined) throw RpcFailure.notFound('stream', String(p['stream_id']));
        if (p['force_keyframe'] === true) st.forceKeyframes++;
        return {};
      }
      case 'presence.set': {
        const s = this.sessionOf(c);
        this.presence.set(s.clientId, {
          mode: typeof p['mode'] === 'string' ? p['mode'] : 'edit',
          selection: Array.isArray(p['selection']) ? p['selection'] : [],
        });
        this.publish('presence', this.presenceMsg());
        return {};
      }
      case 'stage.buffer_map':
        try {
          return stageBufferMap(this.doc, p['target']);
        } catch (err) {
          throw RpcFailure.notFound('buffer target', err instanceof Error ? err.message : '');
        }
      case 'stage.export_points':
        return { epoch: this.epoch, csv: stagePointsCsv(this.doc) };
      case 'stage.pixel_geometry':
        return this.pixelGeometry();
      case 'gesture.begin':
        return this.gestureBegin(p, c);
      case 'gesture.end':
        return this.gestureEnd(p, c);
      case 'live.set':
        this.liveSet(p, c);
        return {};
      case 'live.release': {
        const released = typeof p['path'] === 'string' ? [p['path']] : [...this.live.keys()];
        for (const path of released) this.live.delete(path);
        this.publishLive(released);
        return {};
      }
      case 'live.capture':
        return this.liveCapture(p, c);
      case 'project.new':
        return this.projectNew(p);
      case 'project.open':
        return this.projectOpen(p);
      case 'project.save':
        return this.projectSave(null);
      case 'project.save_as':
        if (typeof p['path'] !== 'string') throw RpcFailure.invalidParams('missing field `path`');
        return this.projectSave(p['path']);
      case 'project.recover':
        return this.projectRecover(p);
      case 'project.list_recent':
        return { items: this.recent.map((r) => ({ ...r })) };
      case 'transport.play':
        this.setTransport({ playing: true });
        return {};
      case 'transport.stop':
        this.setTransport({ playing: false });
        return {};
      case 'transport.bpm':
        if (typeof p['bpm'] !== 'number') throw RpcFailure.invalidParams('missing field `bpm`');
        this.setTransport({ bpm: p['bpm'] });
        return {};
      case 'transport.tap':
        return {};
      case 'output.arm':
        this.setStatus({ armed: true });
        return {};
      case 'output.disarm':
        this.setStatus({ armed: false });
        return {};
      case 'output.blackout':
        if (typeof p['on'] !== 'boolean') throw RpcFailure.invalidParams('missing field `on`');
        if (p['on']) this.patch.clear();
        this.setStatus({ blackout: p['on'] });
        this.syncOverlays();
        return {};
      case 'sys.config.set':
        return this.sysConfigSet(p, c);
      case 'clip.launch':
      case 'clip.stop':
        return this.clipCall(method, p, c);
      case 'panic':
        this.patch.clear();
        this.setStatus({ blackout: true, armed: false });
        this.syncOverlays();
        return {};
      case 'patch.lookup':
      case 'patch.find':
      case 'patch.summary':
      case 'patch.guardrails':
      case 'patch.fix':
      case 'output.test_pattern':
      case 'output.identify':
      case 'output.wire_byte':
      case 'output.color_order.apply':
        return this.patchRequest(method, p, c);
      case 'telemetry.layout':
        return telemetryLayout(this.doc, this.epoch);
      case 'graph.types':
      case 'graph.diagnostics':
      case 'graph.node_types':
        try {
          const res = graphQuery(method, this.doc, p, this.epoch);
          if (method !== 'graph.diagnostics' || typeof p['graph'] !== 'string') return res;
          // M1c B3: shader nodes' build diagnostics (invalid source, GPU rejection, suspect, CPU backend).
          const own = (res as { diagnostics?: Json[] } | null)?.diagnostics ?? [];
          return { diagnostics: [...own, ...this.shaders.graphDiagnostics(this.doc, p['graph'], this.epoch)] };
        } catch (err) {
          throw RpcFailure.notFound('graph', err instanceof Error ? err.message : String(p['graph']));
        }
      case 'shader.reflect':
        if (typeof p['source'] !== 'string') throw RpcFailure.invalidParams('source must be a string');
        return reflectShader(p['source']);
      case 'shader.status':
        try {
          return this.shaders.status(this.doc, p);
        } catch (err) {
          throw RpcFailure.invalidParams(err instanceof Error ? err.message : 'unknown graph');
        }
      case 'shader.enable': {
        if (typeof p['ty'] !== 'string') throw RpcFailure.invalidParams('ty must be a string');
        const res = this.shaders.enable(this.doc, p['ty']);
        this.bumpDiag();
        return res;
      }
      case 'engine.gpu_retry':
        this.shaders.gpuRetry();
        this.bumpDiag();
        return { started: true, detail: 'GPU device creation started' };
      default:
        throw new RpcFailure(-32601, `method not found: ${method}`, { code: 'MethodNotFound', method });
    }
  }

  /** `patch.*` and the patch-mode overlays (patch agent). */
  private patchRequest(method: string, p: Record<string, unknown>, c: Conn): Json {
    try {
      switch (method) {
        case 'patch.lookup':
          return this.patch.lookup(this.doc, this.epoch, p);
        case 'patch.find':
          return this.patch.find(this.doc, this.epoch, p);
        case 'patch.summary':
          return this.patch.summary(this.doc, this.epoch, p);
        case 'patch.guardrails':
          return this.patch.guardrails(this.doc, this.epoch);
        case 'patch.fix': {
          const { label, commands } = this.patch.fix(this.doc, p);
          return this.applyStage({ seq: p['seq'] ?? 0, label, commands }, c, commands);
        }
        case 'output.color_order.apply': {
          const { label, path, value } = this.patch.colorOrder(this.doc, p);
          const commands = [{ kind: 'set', args: { path, value } }];
          return this.applyStage({ seq: p['seq'] ?? 0, label, commands }, c, commands);
        }
        case 'output.test_pattern':
          this.patch.testPattern(this.doc, p);
          break;
        case 'output.identify':
          this.patch.identify(this.doc, p);
          break;
        case 'output.wire_byte':
          this.patch.wireByte(this.doc, p);
          break;
      }
    } catch (err) {
      if (err instanceof PatchError)
        throw err.kind === 'NotFound'
          ? RpcFailure.notFound(err.what, err.message)
          : RpcFailure.invalidParams(err.message);
      throw err;
    }
    this.syncOverlays();
    return null;
  }

  /** `engine.status.overlays` follows the active overlays (absent when none, like the engine). */
  private syncOverlays(): void {
    const overlays = this.patch.overlays();
    const next: EngineStatus = { ...this.status, doc_rev: this.rev, epoch: this.epoch };
    if (overlays.length === 0) delete next.overlays;
    else next.overlays = overlays;
    if (JSON.stringify(next) === JSON.stringify(this.status)) return;
    this.status = next;
    this.publish('engine.status', next);
  }

  private sessionOf(c: Conn): Session {
    if (c.session === null) throw RpcFailure.invalidRequest('no session');
    return c.session;
  }

  private originOf(c: Conn): Origin {
    const s = this.sessionOf(c);
    return s.user === null ? { client: s.clientId, kind: s.kind } : { client: s.clientId, kind: s.kind, user: s.user };
  }

  private hello(p: Record<string, unknown>, c: Conn): HelloResult {
    const proto = isRec(p['protocol']) ? p['protocol'] : {};
    const supported = this.o.supportedMajors ?? [1];
    if (!supported.includes(Number(proto['major']))) {
      // The engine sends the error response, then closes (a later task than the reply).
      setTimeout(() => {
        c.socket.close(4426, 'version mismatch');
      }, 0);
      throw new RpcFailure(-32013, 'version mismatch', { code: 'VersionMismatch', supported });
    }
    if (this.token !== null) {
      const auth = isRec(p['auth']) ? p['auth'] : {};
      if (auth['token'] !== this.token) throw new RpcFailure(-32001, 'unauthorized', { code: 'Unauthorized' });
    }
    const minor = Math.min(Number(proto['minor'] ?? 0), this.o.serverMinor ?? 0);
    const client = isRec(p['client']) ? p['client'] : {};
    const kind: ClientKind = typeof client['kind'] === 'string' ? (client['kind'] as ClientKind) : 'script';
    const resumeReq = isRec(p['resume']) ? p['resume'] : null;
    let resume: ResumeOutcome | undefined;
    let session: Session | null = null;
    let replay: MockPatch[] = [];
    if (resumeReq !== null) {
      const s = this.sessions.get(String(resumeReq['session']));
      const docRev = Number(resumeReq['doc_rev']);
      const retained =
        s?.conn === null &&
        s.disconnectedAt !== null &&
        this.now() - s.disconnectedAt <= (this.o.sessionRetentionMs ?? 60_000);
      const oldest = this.ring[0]?.base_rev ?? this.rev;
      if (retained && docRev >= oldest && docRev <= this.rev) {
        session = s;
        resume = 'ok';
        replay = this.ring.filter((x) => x.rev > docRev);
        // The kept `values` stream reports the current slots on the next tick.
        if (this.o.valuesOnOpen === true)
          setTimeout(() => {
            this.emitAllValues();
          }, 0);
      } else {
        resume = 'resync_required';
      }
    }
    if (session === null) {
      session = {
        id: `S${String(this.nextSession++)}`,
        clientId: this.nextClientId++,
        kind,
        user: null,
        dedupe: new Map(),
        permissions: [...(this.permissionsFor?.(this.nextClientId - 1) ?? this.o.permissions ?? DEFAULT_PERMISSIONS)],
        subs: new Map(),
        streams: new Map(),
        conn: null,
        disconnectedAt: null,
        mode: 'edit',
      };
      this.sessions.set(session.id, session);
    }
    session.conn = c;
    session.disconnectedAt = null;
    c.session = session;
    c.helloDone = true;
    const s = session;
    for (const r of replay)
      queueMicrotask(() => {
        this.sendPatchTo(c, s, r);
      });
    const protocol: ProtocolVersion = { major: 1, minor };
    return {
      session: session.id,
      client_id: session.clientId,
      server: { name: 'lux-engine', version: '0.1.0-mock', build: null, os: 'linux-x86_64' },
      protocol,
      role: 'owner',
      permissions: [...session.permissions],
      features: (this.o.features ?? DEFAULT_FEATURES).filter(
        (f) => !Array.isArray(p['features']) || (p['features'] as unknown[]).includes(f),
      ),
      doc_rev: this.rev,
      show_epoch: this.epoch,
      ...(resume === undefined ? {} : { resume }),
      limits: {
        max_text: 16_777_216,
        max_subs: 64,
        max_streams: 16,
        rate: { cmd_per_s: 500, live_per_s: 2000 },
      },
    };
  }

  /** `ShowLocked` (-32012) for doc edits while the show lock is on and the session lacks `show_lock`. */
  private checkShowLock(c: Conn): void {
    const lock = this.status.show_lock;
    if (lock === undefined || lock === null) return;
    if (this.sessionOf(c).permissions.includes('show_lock')) return;
    throw new RpcFailure(-32012, 'show lock is on', { code: 'ShowLocked' });
  }

  /** `sys.config.set {show_lock}` (admin: `sys.config`). */
  private sysConfigSet(p: Record<string, unknown>, c: Conn): Json {
    const s = this.sessionOf(c);
    if (!s.permissions.includes('sys.config')) throw RpcFailure.forbidden('sys.config');
    const on = p['show_lock'];
    if (on === true) {
      if (this.status.show_lock === undefined || this.status.show_lock === null)
        this.setStatus({
          show_lock: { by: s.clientId, name: s.user ?? `client ${String(s.clientId)}`, since_ms: this.wall() },
        });
    } else if (on === false) {
      const { show_lock: _released, ...rest } = this.status;
      this.status = { ...rest, doc_rev: this.rev, epoch: this.epoch };
      this.publish('engine.status', this.status);
    }
    return {};
  }

  /** `clip.launch` / `clip.stop` (B10 emulation, `live.launch`): immediate launch, no quantize. */
  private clipCall(method: string, p: Record<string, unknown>, c: Conn): Json {
    if (!this.sessionOf(c).permissions.includes('live.launch')) throw RpcFailure.forbidden('live.launch');
    const mixer = isRec(this.doc['mixer']) ? this.doc['mixer'] : {};
    const tracks = isRec(mixer['tracks']) ? mixer['tracks'] : {};
    const track = p['track'];
    if (track !== undefined && (typeof track !== 'string' || !isRec(tracks[track])))
      throw RpcFailure.notFound('track', JSON.stringify(track));
    if (method === 'clip.launch') {
      const slot = p['slot'];
      if (typeof track !== 'string' || typeof slot !== 'number' || !Number.isInteger(slot) || slot < 0)
        throw RpcFailure.invalidParams('clip.launch needs track and slot');
      const t = tracks[track];
      const slots: unknown[] = isRec(t) && Array.isArray(t['clip_slots']) ? (t['clip_slots'] as unknown[]) : [];
      const target = slots[slot];
      if (!isRec(target) || !isRec(target['clip'])) throw RpcFailure.notFound('clip slot', `${track}/${String(slot)}`);
      this.clipsPlaying.set(track, slot);
    } else if (typeof track === 'string') this.clipsPlaying.delete(track);
    else this.clipsPlaying.clear();
    // The session grid rides in `live.state.session` (E3); the mock launches unquantized.
    this.publish('live.state', this.liveState());
    return {};
  }

  /** Publishes on a topic outside the generated `Topic` union (M1d / B10 emulation). */
  private notifyTopic(topic: string, params: Json): void {
    for (const s of this.sessions.values()) {
      if (s.conn === null || ![...s.subs.values()].some((x) => x.topic === topic)) continue;
      this.send(s.conn, { jsonrpc: '2.0', method: topic, params });
    }
  }

  /** Re-publishes the derived meters after a document change (design agent). */
  private publishMeters(): void {
    this.notifyTopic('meters', this.meters());
  }

  /** The current `meters` payload (derived, with the power meters of `setPowerMeters`). */
  private meters(): Json {
    const m = metersOf(this.doc, this.epoch) as Record<string, Json>;
    if (this.powerMeters !== null) m['power'] = this.powerMeters;
    return m;
  }

  private subAdd(p: Record<string, unknown>, c: Conn): SubRef {
    const s = this.sessionOf(c);
    const topic = String(p['topic']) as Topic;
    const id = this.nextSub++;
    s.subs.set(id, { topic });
    // M1d / B10 emulation topics (design agent): their current value, then on change.
    const extra: string = topic;
    if (extra === 'meters') {
      this.send(c, { jsonrpc: '2.0', method: extra, params: this.meters() });
      return { sub: id };
    }
    // `hub.rs` `send_current`: state-like topics deliver their cached value at once.
    const current = this.currentOf(topic);
    if (current !== undefined) this.send(c, { jsonrpc: '2.0', method: topic, params: current });
    return { sub: id };
  }

  private currentOf(topic: Topic): Json {
    switch (topic) {
      case 'presence':
        return this.presenceMsg();
      case 'engine.status':
        return this.status;
      case 'health':
        return this.health();
      case 'history.changed':
        return this.historyChanged();
      case 'live.state':
        return this.liveState();
      case 'ctl.slots': {
        const msg: CtlSlotsMsg = {
          epoch: this.epoch,
          slots: liveSlotsOf(this.doc).map((s, slot) => ({ slot, path: s.path, len: s.len })),
        };
        return msg;
      }
      case 'devices':
        return this.devices === null ? undefined : this.devices;
      // Event streams and topics this mock publishes no cached value for (`hub.rs` `send_current`).
      case 'diag':
      case 'doc.patch':
      case 'doc.reset':
      case 'log':
      case 'meters':
      case 'project.saved':
      case 'stage.layout':
      case 'telemetry.layout':
      case 'telemetry':
        return undefined;
    }
  }

  /** `Hub::health`: derived from the cached status. */
  private health(): Health {
    const status =
      this.status.safe_mode !== undefined && this.status.safe_mode !== null
        ? 'safe_mode'
        : this.status.render_stalled
          ? 'degraded'
          : 'ok';
    const issues = this.status.health_issues ?? [];
    return { status, uptime_s: Math.floor(this.now() / 1000), ...(issues.length > 0 ? { issues } : {}) };
  }

  /** `presence` snapshot: every connected session, in client-id order. */
  private presenceMsg(): Json {
    const clients = [...this.sessions.values()]
      .filter((s) => s.conn !== null)
      .sort((a, b) => a.clientId - b.clientId)
      .map((s) => {
        const p = this.presence.get(s.clientId);
        return {
          client: s.clientId,
          name: s.user ?? `client ${String(s.clientId)}`,
          mode: p?.mode ?? s.mode,
          selection: p?.selection ?? [],
        };
      });
    return { clients };
  }

  private liveState(): LiveStateMsg {
    const slots = liveSlotsOf(this.doc);
    return {
      epoch: this.epoch,
      transport: this.transport,
      live_slots: slots.flatMap((s, i) => (this.live.has(s.path) ? [i] : [])),
      session: [...this.clipsPlaying].map(([track, playing]) => ({ track, playing, queued: null, stopping: false })),
    };
  }

  // ------------------------------------------------------------ commands + undo

  private apply(p: Record<string, unknown>, c: Conn): ApplyResult {
    const s = this.sessionOf(c);
    const seq = Number(p['seq']);
    const cached = seq === 0 ? undefined : s.dedupe.get(seq);
    if (cached !== undefined) return cached;
    if (this.readOnly) throw RpcFailure.forbidden('doc.edit (the project is read-only)');
    const commands = Array.isArray(p['commands']) ? p['commands'] : [];
    if (
      commands.some(
        (cmd) =>
          isRec(cmd) &&
          (cmd['kind'] === 'stage' || cmd['kind'] === 'mixer' || cmd['kind'] === 'graph' || cmd['kind'] === 'project'),
      )
    )
      return this.applyStage(p, c, commands);
    const sets = commands.map((cmd, index) => {
      if (!isRec(cmd) || cmd['kind'] !== 'set' || !isRec(cmd['args']) || typeof cmd['args']['path'] !== 'string')
        throw RpcFailure.invalidParams('unsupported command');
      const value = cmd['args']['value'];
      if (isRec(value) && value['__reject'] === true) {
        throw new RpcFailure(-32010, 'validation failed', {
          code: 'ValidationFailed',
          index,
          reason: { Other: { message: 'rejected by test' } },
        });
      }
      return { path: cmd['args']['path'], value };
    });
    const label = typeof p['label'] === 'string' ? p['label'] : setBatchLabel(sets.map((x) => x.path));
    const origin = this.originOf(c);
    const { patch, entry } = this.execute(sets, origin, label, p['undo'] !== 'skip', seq, s, this.groupKey(p, s));
    const result: ApplyResult = { rev: patch.rev, created: [], undo_entry: entry, diagnostics: [] };
    if (seq !== 0) s.dedupe.set(seq, result);
    return result;
  }

  /** The open gesture an envelope's `group` names, if any. */
  private groupKey(p: Record<string, unknown>, s: Session): string | null {
    const g = p['group'];
    if (!isRec(g) || typeof g['gesture'] !== 'number') return null;
    return `${String(s.clientId)}:${String(g['gesture'])}`;
  }

  /** `cmd.apply` with stage commands: expanded in order against the evolving document (stage agent). */
  private applyStage(p: Record<string, unknown>, c: Conn, commands: readonly unknown[]): ApplyResult {
    const s = this.sessionOf(c);
    const seq = Number(p['seq']);
    const before = clone(this.doc);
    const sets: { path: string; value: Json }[] = [];
    try {
      commands.forEach((cmd, index) => {
        let expanded: { path: string; value: Json }[];
        if (isRec(cmd) && cmd['kind'] === 'set' && isRec(cmd['args']) && typeof cmd['args']['path'] === 'string')
          expanded = [{ path: cmd['args']['path'], value: cmd['args']['value'] }];
        else {
          try {
            const args = isRec(cmd) ? cmd['args'] : null;
            expanded =
              expandMixerCommand(this.doc, cmd) ??
              expandGraphCommand(this.doc, cmd) ??
              expandProjectNodePresetCommand(this.doc, cmd) ??
              expandPatchCommand(this.doc, args) ??
              expandStageCommand(this.doc, args);
          } catch (err) {
            throw new RpcFailure(-32010, 'validation failed', {
              code: 'ValidationFailed',
              index,
              reason: { Other: { message: err instanceof Error ? err.message : String(err) } },
            });
          }
        }
        // Later commands see earlier ones (the engine applies a batch sequentially).
        for (const x of expanded)
          this.applyOp(
            x.value === undefined ? { op: 'remove', path: x.path } : { op: 'add', path: x.path, value: x.value },
          );
        sets.push(...expanded);
      });
    } finally {
      this.doc = before;
    }
    if (p['dry_run'] === true) return { rev: this.rev, created: [], undo_entry: null, diagnostics: [] };
    const label = typeof p['label'] === 'string' ? p['label'] : 'Edit stage';
    const { patch, entry } = this.execute(
      sets,
      this.originOf(c),
      label,
      p['undo'] !== 'skip',
      seq,
      s,
      this.groupKey(p, s),
    );
    const result: ApplyResult = { rev: patch.rev, created: [], undo_entry: entry, diagnostics: [] };
    if (seq !== 0) s.dedupe.set(seq, result);
    return result;
  }

  /** `stage.pixel_geometry`: LXPG of the current props (base64 over WS). */
  private pixelGeometry(): Json {
    const buf = new Uint8Array(stageGeometry(this.doc, this.stageTopo, this.stageGeom));
    let bin = '';
    for (const b of buf) bin += String.fromCharCode(b);
    return { encoding: 'base64', data: btoa(bin) };
  }

  /** Applies `set`s as one batch: one patch, optionally one undo entry. */
  private execute(
    sets: readonly { readonly path: string; readonly value: Json }[],
    origin: Origin,
    label: string,
    record: boolean,
    seq: number | null,
    originSession: Session | null,
    group: string | null = null,
  ): { patch: MockPatch; entry: number | null } {
    const forward: PatchOp[] = [];
    const inverse: PatchOp[] = [];
    const before = clone(this.doc);
    try {
      for (const { path, value } of sets) {
        const prev = this.getAt(path);
        if (value === undefined) {
          // A stage removal (stage agent).
          if (prev === undefined) continue;
          const op: PatchOp = { op: 'remove', path };
          inverse.unshift({ op: 'add', path, value: clone(prev) });
          this.applyOp(op);
          forward.push(op);
          continue;
        }
        const op: PatchOp = prev === undefined ? { op: 'add', path, value } : { op: 'replace', path, value };
        inverse.unshift(prev === undefined ? { op: 'remove', path } : { op: 'replace', path, value: clone(prev) });
        this.applyOp(op);
        forward.push(op);
      }
    } catch (err) {
      this.doc = before;
      throw err;
    }
    const patchOrigin: PatchOrigin = { client: origin.client, kind: origin.kind, label, seq };
    const patch = this.commitPatch(forward, patchOrigin, originSession);
    if (forward.some((op) => touchesLayout(op.path))) {
      this.stageTopo += 1n;
      this.stageGeom += 1n;
      this.publish('stage.layout', { topo_version: Number(this.stageTopo), geom_version: Number(this.stageGeom) });
    }
    let entry: number | null = null;
    const open = group === null ? undefined : this.gestureEntries.get(group);
    const top = this.undoStack[this.undoStack.length - 1];
    if (record && open !== undefined && top?.id === open) {
      // One undo entry per gesture: grouped commands coalesce (01 §6.5).
      entry = open;
      top.forward.push(...forward);
      top.inverse.unshift(...inverse);
    } else if (record) {
      entry = this.nextEntry++;
      if (group !== null) this.gestureEntries.set(group, entry);
      this.undoStack.push({ id: entry, label, origin, at: this.wall(), forward, inverse });
      this.redoStack.length = 0;
      this.publish('history.changed', this.historyChanged());
    }
    this.setStatus({ dirty: true });
    if (forward.some((op) => op.path.startsWith('/mixer/') || op.path.startsWith('/stage/power'))) this.publishMeters();
    if (forward.some((op) => op.path.startsWith('/graphs/'))) this.closeRemovedTaps();
    return { patch, entry };
  }

  /** `stream.closed {reason: "target_removed"}` for node taps whose node is gone (A2 dev 12, nodeeditor agent). */
  private closeRemovedTaps(): void {
    for (const s of this.sessions.values()) {
      for (const [id, st] of s.streams) {
        if (st.kind !== 'node_tap') continue;
        const path = nodeTapPath(st.params);
        if (path === null || this.getAt(path) !== undefined) continue;
        s.streams.delete(id);
        if (s.conn !== null)
          this.send(s.conn, {
            jsonrpc: '2.0',
            method: 'stream.closed',
            params: {
              stream_id: id,
              kind: 'node_tap',
              reason: 'target_removed',
              message: 'the tapped node was removed',
            },
          });
      }
    }
  }

  private historyChanged(): HistoryChangedMsg {
    const top = this.undoStack[this.undoStack.length - 1];
    return {
      can_undo: this.undoStack.length > 0,
      can_redo: this.redoStack.length > 0,
      top_label: top?.label ?? null,
      top_origin: top?.origin ?? null,
    };
  }

  private replay(ops: readonly PatchOp[], origin: Origin, label: string): MockPatch {
    for (const op of ops) this.applyOp(op);
    return this.commitPatch(ops, { client: origin.client, kind: origin.kind, label, seq: null }, null);
  }

  private undo(origin: Origin): UndoResult {
    const e = this.undoStack.pop();
    if (e === undefined) throw RpcFailure.invalidRequest('nothing to undo');
    const patch = this.replay(e.inverse, origin, `Undo ${e.label}`);
    this.redoStack.push(e);
    this.publish('history.changed', this.historyChanged());
    this.setStatus({ dirty: true });
    return { rev: patch.rev, entry: e.id };
  }

  private redo(origin: Origin): UndoResult {
    const e = this.redoStack.pop();
    if (e === undefined) throw RpcFailure.invalidRequest('nothing to redo');
    const patch = this.replay(e.forward, origin, `Redo ${e.label}`);
    this.undoStack.push(e);
    this.publish('history.changed', this.historyChanged());
    this.setStatus({ dirty: true });
    return { rev: patch.rev, entry: e.id };
  }

  /** `UndoStack::list`: the redo stack, then entries newest first. */
  private historyList(limit: number): HistoryItem[] {
    const item = (e: UndoEntry, redo: boolean): HistoryItem => ({
      id: e.id,
      label: e.label,
      origin: e.origin,
      at_ms: e.at,
      redo,
    });
    return [
      ...this.redoStack.map((e) => item(e, true)),
      ...[...this.undoStack].reverse().map((e) => item(e, false)),
    ].slice(0, limit);
  }

  private historyJump(entry: number, origin: Origin): UndoResult {
    const target = this.historyList(Number.MAX_SAFE_INTEGER).find((i) => i.id === entry);
    if (target === undefined) throw RpcFailure.notFound('history entry', String(entry));
    let last: UndoResult = { rev: this.rev, entry: null };
    while (this.undoStack[this.undoStack.length - 1]?.id !== entry)
      last = target.redo ? this.redo(origin) : this.undo(origin);
    return last;
  }

  // ------------------------------------------------------------ gestures + live

  private gestureBegin(p: Record<string, unknown>, c: Conn): GestureBeginResult {
    const s = this.sessionOf(c);
    const gesture = gestureIdOf(p);
    const paths = Array.isArray(p['paths']) ? p['paths'].map(String) : [];
    const driven = paths.map((live) => {
      const binding = docBindingOf(this.doc, live);
      if (binding === null) throw RpcFailure.notFound('live parameter', live);
      return { live, binding, begin: clone(this.getAt(binding.doc)) };
    });
    const key = `${String(s.clientId)}:${String(gesture)}`;
    const result: GestureBeginResult = { owned: [], preempted: [] };
    for (const d of driven) {
      const prev = this.owner.get(d.live);
      this.owner.set(d.live, key);
      if (prev !== undefined && prev !== key) {
        const g = this.gestures.get(prev);
        if (g !== undefined && g.client !== s.clientId) {
          if (!result.preempted.includes(g.client)) result.preempted.push(g.client);
          const holder = [...this.sessions.values()].find((x) => x.clientId === g.client)?.conn;
          // E5: the notice names the preempted gesture and the taker's display name.
          if (holder !== undefined && holder !== null)
            this.send(holder, {
              jsonrpc: '2.0',
              method: 'gesture.preempted',
              params: {
                gesture: g.gesture,
                path: d.live,
                by: s.clientId,
                ...(s.user === null ? {} : { by_name: s.user }),
              },
            });
        }
      }
      result.owned.push(true);
    }
    const open = this.gestures.get(key) ?? { client: s.clientId, gesture, paths: [] };
    for (const d of driven) if (!open.paths.some((x) => x.live === d.live)) open.paths.push(d);
    this.gestures.set(key, open);
    return result;
  }

  /** Releases a gesture's still-owned paths; returns the `set`s a commit would apply. */
  private finishGesture(
    key: string,
    g: OpenGesture,
    final: Record<string, unknown> | null = null,
  ): { path: string; value: Json }[] {
    this.gestures.delete(key);
    const sets: { path: string; value: Json }[] = [];
    for (const d of g.paths) {
      if (this.owner.get(d.live) !== key) continue;
      this.owner.delete(d.live);
      if (final !== null && d.live in final) {
        const v = convertLive(d.binding.conv, final[d.live]);
        if (v !== undefined && v !== null && JSON.stringify(v) !== JSON.stringify(d.begin))
          sets.push({ path: d.binding.doc, value: v });
      }
      this.live.delete(d.live);
    }
    return sets;
  }

  private gestureEnd(p: Record<string, unknown>, c: Conn): ApplyResult | Record<string, never> {
    const s = this.sessionOf(c);
    const key = `${String(s.clientId)}:${String(gestureIdOf(p))}`;
    this.gestureEntries.delete(key);
    const g = this.gestures.get(key);
    if (g === undefined) throw RpcFailure.notFound('group', '');
    if (p['commit'] === true && g.paths.length > 0) {
      // E4: a commit under the show lock is refused; the gesture ends and its live values stay.
      const lock = this.status.show_lock;
      if (lock !== undefined && lock !== null && !s.permissions.includes('show_lock')) {
        this.gestures.delete(key);
        for (const d of g.paths) if (this.owner.get(d.live) === key) this.owner.delete(d.live);
        throw new RpcFailure(-32012, 'show lock is on', { code: 'ShowLocked' });
      }
    }
    const sets = this.finishGesture(key, g, p['commit'] === true && isRec(p['final']) ? p['final'] : null);
    const touched = g.paths.map((d) => d.live);
    if (sets.length === 0) {
      this.publishLive(touched);
      return {};
    }
    const { patch, entry } = this.execute(sets, this.originOf(c), setBatchLabel(sets.map((x) => x.path)), true, 0, s);
    // After the commit: the slots fall back to the new document values.
    this.publishLive(touched);
    return { rev: patch.rev, created: [], undo_entry: entry, diagnostics: [] };
  }

  private liveSet(p: Record<string, unknown>, c: Conn): void {
    const s = this.sessionOf(c);
    const touched: string[] = [];
    const items = Array.isArray(p['items']) ? p['items'] : [p];
    for (const it of items) {
      if (!isRec(it) || typeof it['path'] !== 'string') throw RpcFailure.invalidParams('missing field `path`');
      const path = it['path'];
      if (docBindingOf(this.doc, path) === null) throw RpcFailure.notFound('live parameter', path);
      const owner = this.owner.get(path);
      // A path held by another client's gesture ignores this client's writes.
      if (owner !== undefined && !owner.startsWith(`${String(s.clientId)}:`)) continue;
      this.live.set(path, it['value']);
      touched.push(path);
    }
    this.publishLive(touched);
  }

  /** The slot holds a live override (its `live_slots` mask bit, 01 §10.6). */
  isLive(path: string): boolean {
    return this.live.has(path);
  }

  /** The value a live slot shows: its override, else the document value (01 §10.6). */
  liveValueOf(path: string): number | null {
    const v = this.live.has(path)
      ? this.live.get(path)
      : (() => {
          const b = docBindingOf(this.doc, path);
          return b === null ? undefined : this.getAt(b.doc);
        })();
    if (typeof v === 'number') return v;
    if (typeof v === 'boolean') return v ? 1 : 0;
    return null;
  }

  /** `live.state` plus a `values` frame for the touched slots (the engine's Control tick). */
  private publishLive(paths: readonly string[]): void {
    this.publish('live.state', this.liveState());
    const slots = liveSlotsOf(this.doc);
    const entries: ValuesEntry[] = [];
    for (const path of paths) {
      const slot = slots.findIndex((x) => x.path === path);
      const value = this.liveValueOf(path);
      if (slot >= 0 && value !== null) entries.push({ slot, value });
    }
    if (entries.length > 0) this.emitValues(entries);
  }

  /**
   * `live.capture {scope: param}`: the live value becomes the document value
   * (one undo entry), the override is released (01 §10.6).
   */
  private liveCapture(p: Record<string, unknown>, c: Conn): Json {
    this.checkShowLock(c);
    const scope = isRec(p['scope']) ? p['scope'] : {};
    const path = typeof scope['param'] === 'string' ? scope['param'] : null;
    const paths = path === null ? [...this.live.keys()] : [path];
    const sets: { path: string; value: Json }[] = [];
    for (const live of paths) {
      const b = docBindingOf(this.doc, live);
      if (b === null || !this.live.has(live)) continue;
      const v = convertLive(b.conv, this.live.get(live) ?? null);
      if (v !== undefined && v !== null) sets.push({ path: b.doc, value: v });
      this.live.delete(live);
    }
    if (sets.length === 0) {
      this.publishLive(paths);
      return {};
    }
    const label = typeof p['label'] === 'string' ? p['label'] : setBatchLabel(sets.map((x) => x.path));
    const { patch, entry } = this.execute(sets, this.originOf(c), label, true, 0, this.sessionOf(c));
    this.publishLive(paths);
    return { rev: patch.rev, undo_entry: entry };
  }

  // ------------------------------------------------------------ projects

  private projectName(): string {
    const project = this.doc['project'];
    return isRec(project) && typeof project['name'] === 'string' ? project['name'] : 'Untitled';
  }

  /** `Recent::touch`: moves `path` to the front. */
  private touchRecent(path: string, name: string): void {
    const i = this.recent.findIndex((r) => r.path === path);
    if (i >= 0) this.recent.splice(i, 1);
    this.recent.unshift({ path, name, opened_ms: this.wall() });
    this.recent.length = Math.min(this.recent.length, 20);
  }

  /** `project_done`: the document was replaced (open / new / recover). */
  private replaceDocument(doc: Record<string, Json>, path: string | null, readOnly: boolean): void {
    this.doc = clone(doc);
    this.rev = 0;
    this.epoch++;
    this.projectPath = path;
    this.readOnly = readOnly;
    this.undoStack.length = 0;
    this.redoStack.length = 0;
    this.live.clear();
    this.gestures.clear();
    this.owner.clear();
    this.sendReset('project_open');
    this.publish('history.changed', this.historyChanged());
    this.setStatus({ project: path, dirty: false });
    this.publish('ctl.slots', this.currentOf('ctl.slots'));
    if (path !== null) this.touchRecent(path, this.projectName());
  }

  private projectNew(p: Record<string, unknown>): Json {
    const path = p['path'];
    const name = typeof p['name'] === 'string' ? p['name'] : 'Untitled';
    if (typeof path !== 'string') throw RpcFailure.invalidParams('missing field `path`');
    if (this.files.has(path)) throw RpcFailure.invalidParams(`${path} already exists`);
    const doc = emptyDocument(name);
    this.files.set(path, { name, doc: clone(doc) });
    this.replaceDocument(doc, path, false);
    return { path, name, read_only: false, recovery_available: false, diagnostics: [] };
  }

  private projectOpen(p: Record<string, unknown>): Json {
    const path = p['path'];
    if (typeof path !== 'string') throw RpcFailure.invalidParams('missing field `path`');
    const file = this.files.get(path);
    if (file === undefined)
      throw new RpcFailure(-32020, `load failed: ${path}`, {
        code: 'LoadFailed',
        path,
        diagnostics: [{ severity: 'Error', code: 'E0801', message: 'no project at this path' }],
      });
    this.replaceDocument(file.doc, path, file.locked === true);
    return {
      path,
      name: file.name,
      read_only: file.locked === true,
      recovery_available: file.autosave !== undefined,
      diagnostics: [],
    };
  }

  private projectSave(to: string | null): SaveReport {
    const path = to ?? this.projectPath;
    if (path === null) throw RpcFailure.invalidParams('no project location; use project.save_as');
    if (to === null && this.readOnly)
      throw RpcFailure.forbidden('project.save (the project is read-only or locked by another engine)');
    this.files.set(path, { name: this.projectName(), doc: clone(this.doc) });
    const report: SaveReport = {
      save_id: `save-${String(this.nextSave++)}`,
      rev: this.rev,
      files_written: 3,
      files_deleted: 0,
      bytes: JSON.stringify(this.doc).length,
      duration: { secs: 0, nanos: 1_000_000 },
    };
    if (to !== null) this.touchRecent(path, this.projectName());
    this.projectPath = path;
    this.readOnly = false;
    this.setStatus({ project: path, dirty: false });
    this.publish('project.saved', report);
    return report;
  }

  private projectRecover(p: Record<string, unknown>): Json {
    const choice = p['choice'];
    const path = this.projectPath;
    const file = path === null ? undefined : this.files.get(path);
    if (path === null || file?.autosave === undefined) throw RpcFailure.invalidRequest('no recovery available');
    if (choice === 'open_saved') {
      this.files.set(path, { name: file.name, doc: file.doc });
      return {};
    }
    if (choice !== 'recover' && choice !== 'keep_both') throw RpcFailure.invalidParams('unknown variant');
    this.files.set(path, { name: file.name, doc: file.doc });
    this.replaceDocument(file.autosave, path, false);
    this.setStatus({ dirty: true });
    return { applied: 1, diagnostics: [] };
  }

  // ------------------------------------------------------------ document

  private commitPatch(ops: readonly PatchOp[], origin: PatchOrigin, originSession: Session | null): MockPatch {
    const patch: MockPatch = { rev: this.rev + 1, base_rev: this.rev, ops: clone([...ops]), origin };
    this.rev = patch.rev;
    this.ring.push(patch);
    while (this.ring.length > (this.o.ringSize ?? 2000)) this.ring.shift();
    for (const s of this.sessions.values()) {
      if (s.conn === null) continue;
      const own = s === originSession || s.clientId === origin.client;
      const { seq: _seq, ...rest } = patch.origin;
      this.sendPatchTo(s.conn, s, own ? patch : { ...patch, origin: rest });
    }
    this.emitDocValues(ops);
    return patch;
  }

  /**
   * The engine's `values` stream reports every slot each Control tick; the mock
   * reports the slots a document change touched (without a live override they
   * now show the new document value).
   */
  private emitDocValues(ops: readonly PatchOp[]): void {
    const entries: ValuesEntry[] = [];
    liveSlotsOf(this.doc).forEach((x, slot) => {
      const b = docBindingOf(this.doc, x.path);
      if (b === null || this.live.has(x.path)) return;
      if (!ops.some((op) => b.doc === op.path || b.doc.startsWith(`${op.path}/`))) return;
      const value = this.liveValueOf(x.path);
      if (value !== null) entries.push({ slot, value });
    });
    if (entries.length > 0) this.emitValues(entries);
  }

  /** Every slot's current value: what a freshly opened `values` stream reports first. */
  private emitAllValues(): void {
    const entries: ValuesEntry[] = [];
    liveSlotsOf(this.doc).forEach((x, slot) => {
      const value = this.liveValueOf(x.path);
      if (value !== null) entries.push({ slot, value });
    });
    if (entries.length > 0) this.emitValues(entries);
  }

  private sendPatchTo(c: Conn, s: Session, p: MockPatch): void {
    const subscribed = [...s.subs.values()].some((x) => x.topic === 'doc.patch');
    if (!subscribed || !c.open) return;
    this.send(c, { jsonrpc: '2.0', method: 'doc.patch', params: p });
  }

  private applyOp(op: PatchOp): void {
    if (op.op === 'move' || op.op === 'copy' || op.op === 'test') throw new Error(`unsupported op ${op.op}`);
    const tokens = pointerTokens(op.path);
    const last = tokens.pop();
    if (last === undefined) {
      if (op.op !== 'remove' && isRec(op.value)) this.doc = clone(op.value);
      return;
    }
    let parent: unknown = this.doc;
    for (const t of tokens) {
      if (Array.isArray(parent)) parent = parent[Number(t)];
      else if (isRec(parent)) {
        if (!(t in parent)) parent[t] = {};
        parent = parent[t];
      }
    }
    if (Array.isArray(parent)) {
      const i = last === '-' ? parent.length : Number(last);
      if (op.op === 'remove') parent.splice(i, 1);
      else if (op.op === 'add') parent.splice(i, 0, clone(op.value));
      else parent[i] = clone(op.value);
    } else if (isRec(parent)) {
      if (op.op === 'remove') Reflect.deleteProperty(parent, last);
      else parent[last] = clone(op.value);
    }
  }
}
