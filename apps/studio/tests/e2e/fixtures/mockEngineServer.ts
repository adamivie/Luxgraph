/**
 * A real WebSocket endpoint for e2e tests, backed by the in-process
 * MockEngine with the M1a emulation layer (tests/unit/support/m1aEngine.ts).
 * Each browser connection is bridged to one MockSocket; test controls (drop,
 * refuse, inspect received messages and the document) act on the engine.
 */

import { type AddressInfo } from 'node:net';

import { type WebSocket, WebSocketServer } from 'ws';

/** The parts of a MockSocket the bridge drives (structural; the engine module is loaded at run time). */
interface BridgedSocket {
  onopen: ((ev: unknown) => unknown) | null;
  onmessage: ((ev: { readonly data: unknown }) => unknown) | null;
  onclose: ((ev: { readonly code: number; readonly reason: string }) => unknown) | null;
  /** WebSocket ready state (0 connecting, 1 open, 2 closing, 3 closed). */
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

export interface ReceivedMessage {
  readonly method: string;
  readonly params: unknown;
}

export interface EngineControls {
  socketFactory(url: string): BridgedSocket;
  refuseConnections: boolean;
  /** `sys.ping` replies are sent this many ms late (sets the RTT the top bar shows). */
  pingDelayMs: number;
  dropAll(code?: number): void;
  allReceived(method?: string): ReceivedMessage[];
  getAt(pointer: string): unknown;
  /** Publishes device health (the M1 engine publishes none; the Output table shows it when present). */
  setDevices(payload: unknown): void;
  /** Patches `engine.status` (Perform/Show goldens: show lock, armed, blackout). */
  setStatus(patch: Record<string, unknown>): void;
  /** Applies patch ops as another client's edit and broadcasts them (e.g. a power model). */
  injectPatch(ops: readonly { readonly op: string; readonly path: string; readonly value?: unknown }[]): unknown;
  /** Publishes these power meters (`MetersMsg.power`) instead of the derived ones (null: derived). */
  setPowerMeters(power: readonly unknown[] | null): void;
  /** Scripts a shader node's build state (`shader.status`; M1c B3 editor e2e). */
  setShaderState(node: string, state: string, diagnostics?: readonly unknown[]): void;
  /** Open `node_tap` streams across every session (node editor e2e, test 8). */
  openNodeTaps(): number;
  /** Reports `node`'s open `node_tap` streams as stalled for `cause` (`engine.status.node_tap_stalls`), or clears them. */
  stallNodeTap(node: string, cause: string | null): void;
  /** The engine's live override on a doc path (Show mode controls), else undefined. */
  liveValueOf(path: string): unknown;
  /** The document revision. */
  readonly rev: number;
  /** The slot holds a live override. */
  isLive(path: string): boolean;
  /** `engine.status` as the mock publishes it (show lock holder). */
  readonly status: { readonly show_lock?: unknown };
}

export interface M1aControls {
  readonly engine: EngineControls;
  undoLabels(): string[];
}

interface M1aModule {
  readonly createM1aEngine: (opts?: Record<string, unknown>) => M1aControls;
  readonly demoDocument: () => Record<string, unknown>;
}

function isM1aModule(v: unknown): v is M1aModule {
  return (
    typeof v === 'object' &&
    v !== null &&
    typeof (v as { createM1aEngine?: unknown }).createM1aEngine === 'function' &&
    typeof (v as { demoDocument?: unknown }).demoDocument === 'function'
  );
}

/** Node 22 has no global CloseEvent; the MockEngine constructs one when it closes a socket. */
function ensureCloseEvent(): void {
  if (typeof (globalThis as { CloseEvent?: unknown }).CloseEvent === 'function') return;
  class CloseEventPolyfill extends Event {
    readonly code: number;
    readonly reason: string;
    readonly wasClean: boolean;
    constructor(type: string, init: { code?: number; reason?: string; wasClean?: boolean } = {}) {
      super(type);
      this.code = init.code ?? 0;
      this.reason = init.reason ?? '';
      this.wasClean = init.wasClean ?? false;
    }
  }
  Object.defineProperty(globalThis, 'CloseEvent', { value: CloseEventPolyfill, configurable: true, writable: true });
}

export interface MockEngineServer {
  readonly url: string;
  readonly m1a: M1aControls;
  readonly close: () => Promise<void>;
}

export interface MockEngineServerOptions {
  /** Replaces the demo document's `stage` (Output goldens: conflicts, overflow). */
  readonly stage?: Record<string, unknown>;
  /** Graphs merged over the demo document's `graphs` (node editor e2e: a 12-node graph). */
  readonly graphs?: Record<string, unknown>;
  /** Adds clip slots (t1: Intro, Drop, empty; t2: Sweep) for the clip grid scenarios. */
  readonly clipSlots?: boolean;
  /** With `clipSlots`: track t3 gets a filled slot playing this graph (so it has a running instance to time). */
  readonly playGraph?: string;
  /**
   * Adds a small prop far from the truss ("Window", 12 px at the stage's corner) and scopes
   * track t1 to it, so t1's track tap lights a few pixels only (clip thumbnail framing, C1).
   */
  readonly scopedTrack?: boolean;
  /** Track taps strobe: frame `seq` is lit only when `seq % period < on` (clip posters, C1 §6.1). */
  readonly trackStrobe?: { readonly period: number; readonly on: number };
  /** Adds this many tracks after the demo's three (mixer overflow: edge fade, "N more" chip). */
  readonly extraTracks?: number;
  /** Gives track t1 three inserts (strips with and without inserts keep equal fader heights). */
  readonly inserts?: boolean;
  /** Gesture grace after a drop (01 §10.7; the engine's 2 s). Default 0 = finish at once. */
  readonly gestureGraceMs?: number;
  /** Session keep window for resume (01 §10.9; the engine's `--session-keep-s`). */
  readonly sessionRetentionMs?: number;
}

function rec(v: unknown): Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

/** The demo project's tracks get clip slots (the demo has none; Content editors are M1c-B). */
function withClipSlots(doc: Record<string, unknown>, playGraph?: string): void {
  const tracks = rec(rec(doc['mixer'])['tracks']);
  const slot = (name: string | null, graph = 'g1') => ({
    clip: name === null ? null : { clip: `c-${name}`, graph, name },
    has_stop: true,
  });
  tracks['t1'] = { ...rec(tracks['t1']), clip_slots: [slot('Intro'), slot('Drop'), slot(null)] };
  tracks['t2'] = { ...rec(tracks['t2']), clip_slots: [slot('Sweep')] };
  if (playGraph !== undefined) tracks['t3'] = { ...rec(tracks['t3']), clip_slots: [slot('Played', playGraph)] };
}

/** A 12-pixel prop at the far corner of the stage, and track t1 scoped to it. */
function withScopedTrack(doc: Record<string, unknown>): void {
  const stage = rec(doc['stage']);
  const props = rec(stage['props']);
  props['p2'] = {
    id: 'p2',
    name: 'Window',
    model: { type: 'Line', nodes: 12, strings: 1, length_m: 0.3, spacing: 'Centers' },
    transform: { translation: [4, 0.2, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
  };
  stage['props'] = props;
  const order = stage['emitter_order'];
  if (Array.isArray(order)) stage['emitter_order'] = [...(order as unknown[]), { Prop: 'p2' }];
  const tracks = rec(rec(doc['mixer'])['tracks']);
  tracks['t1'] = { ...rec(tracks['t1']), scope: { selection: { Emitter: { Prop: 'p2' } }, invert: false } };
}

const EXTRA_TRACK_NAMES = ['Ambient', 'Chase', 'Sparkle', 'Pulse', 'Fire', 'Rain', 'Twinkle', 'Wave', 'Glow', 'Flash'];

/** `count` more tracks (t4…), each with its own colour and opacity. */
function withExtraTracks(doc: Record<string, unknown>, count: number): void {
  const mixer = rec(doc['mixer']);
  const tracks = rec(mixer['tracks']);
  const order = Array.isArray(mixer['track_order']) ? [...(mixer['track_order'] as unknown[])] : [];
  for (let i = 0; i < count; i++) {
    const id = `t${String(4 + i)}`;
    const hue = (i * 47) % 360;
    tracks[id] = {
      id,
      name: EXTRA_TRACK_NAMES[i % EXTRA_TRACK_NAMES.length] ?? `Track ${String(4 + i)}`,
      color: [
        Math.round(128 + 127 * Math.cos((hue * Math.PI) / 180)),
        Math.round(128 + 127 * Math.cos(((hue - 120) * Math.PI) / 180)),
        Math.round(128 + 127 * Math.cos(((hue + 120) * Math.PI) / 180)),
      ],
      source: null,
      mixer: { opacity: 0.4 + (i % 6) * 0.1, intensity: 1, blend: 'Normal', mute: false, solo: false },
    };
    order.push(id);
  }
  mixer['tracks'] = tracks;
  mixer['track_order'] = order;
}

/** Track t1 gets three inserts. */
function withInserts(doc: Record<string, unknown>): void {
  const tracks = rec(rec(doc['mixer'])['tracks']);
  tracks['t1'] = {
    ...rec(tracks['t1']),
    inserts: [
      { id: 'i1', name: 'Blur', graph: 'g1', bypass: false, mix: 1 },
      { id: 'i2', name: 'Hue shift', graph: 'g1', bypass: true, mix: 0.5 },
      { id: 'i3', name: 'Strobe', graph: 'g1', bypass: false, mix: 1 },
    ],
  };
}

export async function startMockEngineServer(opts: MockEngineServerOptions = {}): Promise<MockEngineServer> {
  ensureCloseEvent();
  // Loaded at run time so the e2e TypeScript project does not compile the app's sources.
  const modulePath = new URL('../../unit/support/m1aEngine.ts', import.meta.url).href;
  const mod: unknown = await import(modulePath);
  if (!isM1aModule(mod)) throw new Error('m1aEngine module has no createM1aEngine');
  const doc = mod.demoDocument();
  if (opts.stage !== undefined) doc['stage'] = opts.stage;
  if (opts.graphs !== undefined)
    doc['graphs'] = { ...(doc['graphs'] as Record<string, unknown> | undefined), ...opts.graphs };
  if (opts.clipSlots === true) withClipSlots(doc, opts.playGraph);
  if (opts.scopedTrack === true) withScopedTrack(doc);
  if (opts.extraTracks !== undefined) withExtraTracks(doc, opts.extraTracks);
  if (opts.inserts === true) withInserts(doc);
  const custom =
    opts.stage !== undefined ||
    opts.graphs !== undefined ||
    opts.clipSlots === true ||
    opts.scopedTrack === true ||
    opts.extraTracks !== undefined ||
    opts.inserts === true;
  const m1a = mod.createM1aEngine({
    valuesOnOpen: true,
    ...(custom ? { doc } : {}),
    ...(opts.trackStrobe === undefined ? {} : { trackStrobe: opts.trackStrobe }),
    ...(opts.gestureGraceMs === undefined ? {} : { gestureGraceMs: opts.gestureGraceMs }),
    ...(opts.sessionRetentionMs === undefined ? {} : { sessionRetentionMs: opts.sessionRetentionMs }),
  });
  m1a.engine.setDevices({
    devices: [
      { device: 'c1', state: 'Online', reasons: [], fps: 44, rtt_ms: 2 },
      { device: 'c2', state: 'Disabled', reasons: [] },
    ],
  });

  const wss = new WebSocketServer({ host: '127.0.0.1', port: 0, path: '/ws' });
  await new Promise<void>((resolve) => {
    wss.once('listening', resolve);
  });
  const { port } = wss.address() as AddressInfo;
  const url = `ws://127.0.0.1:${String(port)}/ws`;

  wss.on('connection', (ws: WebSocket) => {
    const sock = m1a.engine.socketFactory(url);
    const early: string[] = [];
    let open = false;
    sock.onopen = () => {
      open = true;
      for (const m of early.splice(0)) sock.send(m);
    };
    sock.onmessage = (ev) => {
      if (ws.readyState !== ws.OPEN) return;
      const d = ev.data;
      if (typeof d === 'string') ws.send(d);
      else if (d instanceof ArrayBuffer) ws.send(Buffer.from(d));
    };
    sock.onclose = (ev) => {
      // Engine-side drops reach the browser as a clean "service restart" close (no console noise).
      if (ws.readyState === ws.OPEN || ws.readyState === ws.CONNECTING)
        ws.close(ev.code >= 3000 ? ev.code : 1012, ev.reason);
    };
    ws.on('message', (data: Buffer, isBinary: boolean) => {
      if (isBinary) return;
      const text = data.toString('utf8');
      // A frame still in flight when the engine dropped the socket is lost, as on a real network.
      if (sock.readyState === 1) sock.send(text);
      else if (!open) early.push(text);
    });
    ws.on('close', () => {
      sock.close();
    });
  });

  return {
    url,
    m1a,
    close: () =>
      new Promise<void>((resolve) => {
        for (const c of wss.clients) c.terminate();
        wss.close(() => {
          resolve();
        });
      }),
  };
}
