/**
 * Holds the `node_tap` streams the scheduler decides (`stream.open {kind:
 * "node_tap", rate_hz: 15, params: {graph, instance?, node, port, preview:
 * {thumb: [192, 108]} | "scalar"}}`, one lease per tap through
 * `EngineClient.openStream`), parses frames (`parseTapImage`), blooms them
 * and feeds the `ThumbnailCache`. Decisions run on a 250 ms timer, never per
 * frame, and apply only after the viewport settled (`decideTaps`). Blooms go
 * through one window-wide {@link BloomQueue}: latest frame per node, round
 * robin, at most a quarter of the main thread (software GL would otherwise
 * starve the UI and the decisions themselves).
 *
 * One {@link TapHub} per window (`tapHubFor(services)`) owns the cache, the
 * open set and the busy set, so the node cards inside the canvas and the
 * inspector the shell renders outside it show the same bitmaps.
 *
 * Taps address the node of the edited graph; inside an inline subgraph the
 * tap carries the host chain (`NodeTapParams.at`, M1c-C1 X1) when the engine
 * negotiated `graph.at.v1`. Against an older engine inner nodes have no live
 * tap: they keep their last bitmap or their type glyph. Removed taps are
 * released immediately (not after the stream close grace), so the engine
 * never holds more than 8 of this editor's taps (07 §27.6 test 8; M1c-C1 X7:
 * 8 per session per graph instance).
 *
 * A refused open (`Busy`) records the engine's message (A2 deviation 11) for
 * the busy chip's tooltip. A stream the engine ends on its own
 * (`stream.closed`, deviation 12: the node was removed) closes the tap and
 * clears its thumbnail.
 *
 * Owner: nodeeditor agent (M1c-C1; panels agent in B2).
 */

import { useEffect, useMemo, useRef, useSyncExternalStore } from 'react';

import {
  type EdgeDoc,
  type EntityId,
  type GraphDoc,
  type GraphTarget,
  type NodeCatalogue,
  type NodeDescriptor,
  type PortType,
  parsePortTypeSpec,
  type ResolvedTypes,
} from '@/model';
import { LuxRpcError, type StreamFrameMsg, type StreamLease, type StreamSpec } from '@/net';
import { type DecoderOutMsg } from '@/preview';
import { type ShellServices, useEngine, useServices } from '@/shell';
import { getFxMode } from '@/design';

import { type GraphEditor } from '../graphEditorStore';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { graphStoreFor, useCatalogue, useGraphRead, useResolvedTypes } from '../graphContext';
import { instanceJson } from '../panels/graphNavigation';
import {
  type BloomCompositor,
  createBloomCompositor,
  THUMBNAIL_BLOOM,
  THUMBNAIL_BLOOM_LOW_FX,
} from './bloomCompositor';
import { BloomQueue, type BloomQueueTimers } from './bloomQueue';
import { imageLuminance, isTapImageError, parseTapImage } from './imageFrame';
import { decideTaps, DECISION_INTERVAL_MS, desiredTaps, type TapCandidate } from './tapScheduler';
import { SnapshotStore, ThumbnailCache, thumbKey } from './thumbnailCache';

/** Thumbnail tap size (B2 doc §4.3: 192 × 108, the card's thumbnail slot). */
export const THUMB_SIZE: readonly [number, number] = [192, 108];
/** Tap stream rate (07 §8.6: ≤ 15 Hz). */
export const TAP_RATE_HZ = 15;
/** A live tap's snapshot is persisted at most this often. */
export const SNAPSHOT_EVERY_MS = 10_000;

export const REROUTE_TYPE = 'lux.struct.reroute@1';
export const GRAPH_OUTPUT_TYPE = 'lux.struct.graph_output@1';

/** The busy chip's text when the engine sent no message. */
export const BUSY_FALLBACK = 'All engine preview slots are busy; retrying';

export interface NodeTapsState {
  readonly open: ReadonlySet<EntityId>;
  readonly busy: ReadonlySet<EntityId>;
  /** Why each busy node was refused (the engine's `Busy.message`, else {@link BUSY_FALLBACK}). */
  readonly busyReason: ReadonlyMap<EntityId, string>;
  readonly cache: ThumbnailCache;
  /**
   * Bumped when a key gets its first cache entry. The cache notifies per key, but a view that
   * renders differently with and without an entry (the card's empty placeholder) re-renders on the
   * hub snapshot, and a first bitmap can arrive after the last open/busy change.
   */
  readonly filled: number;
}

/** How an output previews (07 §8.6): image tap, scalar tap, or none (Texture: `W01-NODE-TAP`). */
export function previewKindOf(type: PortType | null, spec: unknown): 'thumb' | 'scalar' | null {
  let t: PortType | null = type;
  if (t === null) {
    const s = parsePortTypeSpec(spec);
    if (s === null) return null;
    // Unresolved polymorphic outputs carry frames/fields in every built-in that has them.
    if (s.kind !== 'exact') return 'thumb';
    t = s.type;
  }
  if (t === 'Frame' || t.startsWith('Field<') || t.startsWith('PixelSignal<')) return 'thumb';
  if (t === 'Scalar' || t === 'Int' || t === 'Bool' || t === 'Color' || t === 'Vec2' || t === 'Vec3' || t === 'Vec4')
    return 'scalar';
  return null;
}

/** The output a node's thumbnail shows: its first previewable output port. */
export function previewPort(
  node: EntityId,
  d: NodeDescriptor | undefined,
  types: ResolvedTypes | null,
): { readonly port: string; readonly preview: 'thumb' | 'scalar' } | null {
  if (d === undefined || d.ty === REROUTE_TYPE) return null;
  for (const o of d.outputs) {
    const preview = previewKindOf(types?.get(node, 'out', o.key)?.type ?? null, o.type);
    if (preview !== null) return { port: o.key, preview };
  }
  return null;
}

/** Nodes whose output feeds a graph output node (07 §8.6 "is graph output"). */
export function graphOutputSources(graph: GraphDoc): ReadonlySet<EntityId> {
  const out = new Set<EntityId>();
  const edges: Iterable<EdgeDoc> = graph.edges.values();
  for (const e of edges) if (graph.nodes.get(e.to.node)?.ty === GRAPH_OUTPUT_TYPE) out.add(e.from.node);
  return out;
}

/** Scheduler candidates for the visible nodes of a document graph. */
export function tapCandidates(args: {
  readonly graph: GraphDoc;
  readonly catalogue: NodeCatalogue;
  readonly types: ResolvedTypes | null;
  readonly visible: readonly EntityId[];
  readonly editor: Pick<
    GraphEditor,
    'selection' | 'hoverNode' | 'hoverNodeSince' | 'pinned' | 'recentlyEdited' | 'viewport' | 'viewportSize'
  >;
  readonly cardArea: number;
}): TapCandidate[] {
  const { graph, catalogue, types, editor } = args;
  const outputs = graphOutputSources(graph);
  const viewArea = Math.max(1, editor.viewportSize.w * editor.viewportSize.h);
  const area = Math.min(1, (args.cardArea * editor.viewport.zoom * editor.viewport.zoom) / viewArea);
  const out: TapCandidate[] = [];
  for (const id of args.visible) {
    const n = graph.nodes.get(id);
    if (n === undefined) continue;
    const p = previewPort(id, catalogue.get(n.ty), types);
    if (p === null) continue;
    out.push({
      node: id,
      port: p.port,
      preview: p.preview,
      selected: editor.selection.nodes.has(id),
      hoveredSince: editor.hoverNode === id ? editor.hoverNodeSince : null,
      graphOutput: outputs.has(id),
      pinned: editor.pinned.has(id),
      areaFraction: area,
      editedAt: editor.recentlyEdited.get(id) ?? null,
    });
  }
  return out;
}

/** True while a pointer gesture runs (07 §8.6: no tap changes mid-gesture). */
export function gestureActive(e: Pick<GraphEditor, 'interaction'>): boolean {
  return e.interaction.kind !== 'idle';
}

/** Where tap frames come from: the client's main-thread routing and the decode worker (kind 3). */
export interface TapTransport {
  readonly openStream: (spec: StreamSpec, onPayload: (payload: Uint8Array) => void) => StreamLease;
  readonly onStreamError: (fn: (spec: StreamSpec, err: unknown) => void) => () => void;
  /** `stream.closed` notifications (engine-side end of a stream, A2 deviation 12). */
  readonly onStreamClosed: (fn: (closed: StreamClosedNotice) => void) => () => void;
}

/** The `stream.closed` params the tap hub reads (`StreamClosedMsg`). */
export interface StreamClosedNotice {
  readonly streamId: number;
  readonly reason: string;
  readonly message: string;
}

/** Parses `stream.closed` params (null when malformed). */
export function parseStreamClosed(params: unknown): StreamClosedNotice | null {
  if (typeof params !== 'object' || params === null) return null;
  const r = params as Readonly<Record<string, unknown>>;
  const id = r['stream_id'];
  if (typeof id !== 'number' || !Number.isInteger(id)) return null;
  return {
    streamId: id,
    reason: typeof r['reason'] === 'string' ? r['reason'] : 'failed',
    message: typeof r['message'] === 'string' ? r['message'] : '',
  };
}

interface OpenTap {
  readonly key: string;
  readonly spec: StreamSpec;
  readonly lease: StreamLease;
  readonly preview: 'thumb' | 'scalar';
  readonly port: string;
}

/** The context of the taps being applied (one graph and instance at a time). */
export interface TapContext {
  readonly graph: EntityId;
  /** `GraphOwner` JSON, null = the engine's choice (first playing, else a preview instance). */
  readonly instance: unknown;
  /** Inline subgraph host chain inside `graph` (empty: the document graph itself). */
  readonly at: readonly EntityId[];
}

function isBusy(err: unknown): boolean {
  return err instanceof LuxRpcError && (err.kind === 'Busy' || err.code === -32011);
}

/** The engine's reason for a `Busy` refusal (`LuxError::Busy.message`, M1c-C1), or the fallback. */
export function busyReasonOf(err: unknown): string {
  if (err instanceof LuxRpcError) {
    const m = err.data?.['message'];
    if (typeof m === 'string' && m.trim() !== '') return m;
  }
  return BUSY_FALLBACK;
}

function sameChain(a: readonly EntityId[], b: readonly EntityId[]): boolean {
  return a.length === b.length && a.every((x, i) => b[i] === x);
}

/** Per-window owner of the node taps, the thumbnail cache and the bloom compositor. */
export class TapHub {
  readonly cache = new ThumbnailCache();
  private readonly open = new Map<EntityId, OpenTap>();
  private readonly busyAt = new Map<EntityId, { readonly at: number; readonly reason: string }>();
  private readonly listeners = new Set<() => void>();
  /** Blooms waiting for the main-thread budget (live frames and restored snapshots). */
  private readonly blooms: BloomQueue;
  private readonly lastSnapshot = new Map<EntityId, number>();
  /** Preview port per node (candidates and restored snapshots), for `nodeKey`. */
  private readonly ports = new Map<EntityId, string>();
  private snapshot: NodeTapsState = {
    open: new Set(),
    busy: new Set(),
    busyReason: new Map(),
    cache: this.cache,
    filled: 0,
  };
  private transport: TapTransport | null = null;
  private unsubError: (() => void) | null = null;
  private unsubClosed: (() => void) | null = null;
  private context: TapContext | null = null;
  private compositor: BloomCompositor | null = null;
  private readonly now: () => number;
  private readonly snapshots: SnapshotStore | null;
  private readonly makeCompositor: () => BloomCompositor;

  constructor(
    opts: {
      readonly now?: () => number;
      readonly snapshots?: SnapshotStore | null;
      readonly compositor?: () => BloomCompositor;
      readonly timers?: BloomQueueTimers;
    } = {},
  ) {
    this.now = opts.now ?? (() => performance.now());
    this.blooms = new BloomQueue({ now: this.now, ...(opts.timers === undefined ? {} : { timers: opts.timers }) });
    this.snapshots = opts.snapshots ?? null;
    this.makeCompositor = opts.compositor ?? createBloomCompositor;
  }

  readonly subscribe = (fn: () => void): (() => void) => {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  };

  readonly getSnapshot = (): NodeTapsState => this.snapshot;

  /** Currently open taps (node ids). */
  openNodes(): ReadonlySet<EntityId> {
    return this.snapshot.open;
  }

  /** When each busy node was refused (the scheduler retries after `BUSY_RETRY_MS`). */
  busyMap(): ReadonlyMap<EntityId, number> {
    return new Map([...this.busyAt].map(([n, b]) => [n, b.at] as const));
  }

  /** The cache key of a node in the current context. */
  keyOf(node: EntityId, port: string): string {
    return thumbKey(this.instanceKey(), node, port);
  }

  /** The engine stream id of `node`'s open tap (null when closed or not open yet). */
  streamIdOf(node: EntityId): number | null {
    return this.open.get(node)?.lease.streamId() ?? null;
  }

  /** The cache key of a node's preview port as last scheduled or restored (null before either). */
  nodeKey(node: EntityId): string | null {
    const port = this.ports.get(node);
    return port === undefined ? null : this.keyOf(node, port);
  }

  private instanceKey(): string {
    const i = this.context?.instance ?? null;
    const base = i === null ? `auto:${this.context?.graph ?? ''}` : JSON.stringify(i);
    const at = this.context?.at ?? [];
    return at.length === 0 ? base : `${base}@${at.join('>')}`;
  }

  /** The snapshot store's node key (inner nodes are keyed under their host chain). */
  private snapshotNode(node: EntityId): string {
    const at = this.context?.at ?? [];
    return at.length === 0 ? node : `${at.join('>')}>${node}`;
  }

  /** Connects to a transport (a new connection closes every tap first). */
  attach(transport: TapTransport | null): void {
    if (transport === this.transport) return;
    this.closeAll();
    this.unsubError?.();
    this.unsubError = null;
    this.unsubClosed?.();
    this.unsubClosed = null;
    this.transport = transport;
    if (transport !== null) {
      this.unsubClosed = transport.onStreamClosed((closed) => {
        this.onClosed(closed);
      });
      this.unsubError = transport.onStreamError((spec, err) => {
        if (spec.kind !== 'node_tap') return;
        const node = (spec.params as { readonly node?: unknown } | undefined)?.node;
        if (typeof node !== 'string') return;
        const t = this.open.get(node);
        if (t?.spec !== spec) return;
        // Refused (all slots busy, or the node vanished): drop it; a busy node is retried later.
        this.closeTap(node);
        if (isBusy(err)) this.busyAt.set(node, { at: this.now(), reason: busyReasonOf(err) });
        this.publish();
      });
    }
  }

  /** Switches graph / instance: every tap of the previous context closes. */
  setContext(ctx: TapContext | null): void {
    const same =
      ctx !== null &&
      this.context !== null &&
      ctx.graph === this.context.graph &&
      sameChain(ctx.at, this.context.at) &&
      JSON.stringify(ctx.instance) === JSON.stringify(this.context.instance);
    if (same || (ctx === null && this.context === null)) return;
    this.closeAll();
    this.busyAt.clear();
    this.ports.clear();
    this.context = ctx;
    this.publish();
  }

  /** Makes the open set equal `desired` (closes first, so the engine's slot count never overshoots). */
  apply(desired: readonly TapCandidate[]): void {
    const transport = this.transport;
    const ctx = this.context;
    if (transport === null || ctx === null) return;
    const want = new Map(desired.map((c) => [c.node, c]));
    for (const c of desired) this.ports.set(c.node, c.port);
    for (const [node, t] of [...this.open]) {
      const c = want.get(node);
      if (c?.port !== t.port || c.preview !== t.preview) this.closeTap(node);
    }
    for (const c of desired) {
      if (this.open.has(c.node)) continue;
      this.busyAt.delete(c.node);
      const spec: StreamSpec = {
        kind: 'node_tap',
        rate_hz: TAP_RATE_HZ,
        params: {
          graph: ctx.graph,
          ...(ctx.instance === null ? {} : { instance: ctx.instance }),
          ...(ctx.at.length === 0 ? {} : { at: [...ctx.at] }),
          node: c.node,
          port: c.port,
          preview: c.preview === 'thumb' ? { thumb: [THUMB_SIZE[0], THUMB_SIZE[1]] } : 'scalar',
        },
      };
      const key = this.keyOf(c.node, c.port);
      const lease = transport.openStream(spec, (payload) => {
        this.onPayload(c.node, key, c.preview, payload);
      });
      this.open.set(c.node, { key, spec, lease, preview: c.preview, port: c.port });
    }
    this.publish();
  }

  /** Restores persisted snapshots (paused) for nodes that have no bitmap yet. */
  restoreSnapshots(nodes: readonly { readonly node: EntityId; readonly port: string }[]): void {
    const ctx = this.context;
    if (this.snapshots === null || ctx === null) return;
    for (const { node, port } of nodes) {
      this.ports.set(node, port);
      const key = this.keyOf(node, port);
      if (this.cache.get(key) !== undefined) continue;
      // A live frame (or a restore) already waiting for this node wins.
      if (this.blooms.has(node)) continue;
      const img = this.snapshots.load(ctx.graph, this.snapshotNode(node));
      if (img === null) continue;
      this.blooms.submit(node, () =>
        this.bloomer()
          .bloom(img, getFxMode() === 'low' ? THUMBNAIL_BLOOM_LOW_FX : THUMBNAIL_BLOOM)
          .then(
            (bmp) => {
              if (this.cache.get(key) !== undefined) {
                bmp.close();
                return;
              }
              this.fill(key, () => {
                this.cache.put(key, bmp, this.now(), imageLuminance(img));
                this.cache.pause(key);
              });
            },
            () => undefined,
          ),
      );
    }
  }

  private bloomer(): BloomCompositor {
    this.compositor ??= this.makeCompositor();
    return this.compositor;
  }

  private onPayload(node: EntityId, key: string, preview: 'thumb' | 'scalar', payload: Uint8Array): void {
    if (this.open.get(node)?.key !== key) return;
    const img = parseTapImage(payload);
    if (isTapImageError(img)) return;
    if (img.kind === 'scalar') {
      if (preview === 'scalar') {
        const value = img.value;
        this.fill(key, () => {
          this.cache.putScalar(key, this.now(), value);
        });
      }
      return;
    }
    // Latest frame wins: a frame still waiting for the bloom budget is replaced (the parsed image
    // owns a copy of its texels, so the transport's buffer is not retained).
    this.blooms.submit(node, () =>
      this.bloomer()
        .bloom(img, getFxMode() === 'low' ? THUMBNAIL_BLOOM_LOW_FX : THUMBNAIL_BLOOM)
        .then(
          (bmp) => {
            if (this.open.get(node)?.key !== key) {
              bmp.close();
              return;
            }
            const at = this.now();
            this.fill(key, () => {
              this.cache.put(key, bmp, at, imageLuminance(img));
            });
            const ctx = this.context;
            const last = this.lastSnapshot.get(node);
            if (this.snapshots !== null && ctx !== null && (last === undefined || at - last >= SNAPSHOT_EVERY_MS)) {
              this.lastSnapshot.set(node, at);
              this.snapshots.save(ctx.graph, this.snapshotNode(node), img);
            }
          },
          () => undefined,
        ),
    );
  }

  /**
   * The engine ended a stream (`stream.closed`): a tap of ours whose node was removed closes and
   * its thumbnail clears (no paused bitmap of a node that no longer exists). Other reasons
   * (`failed`, `project_closed`) keep the paused bitmap.
   */
  private onClosed(closed: StreamClosedNotice): void {
    for (const [node, t] of this.open) {
      if (t.lease.streamId() !== closed.streamId) continue;
      this.closeTap(node);
      if (closed.reason === 'target_removed') {
        this.cache.drop(t.key);
        this.ports.delete(node);
      }
      this.publish();
      return;
    }
  }

  /** Releases a tap at once; its bitmap stays, greyed as paused (07 §8.6: never blank). */
  private closeTap(node: EntityId): void {
    const t = this.open.get(node);
    if (t === undefined) return;
    this.open.delete(node);
    this.blooms.cancel(node);
    t.lease.release({ immediate: true });
    this.cache.pause(t.key);
  }

  private closeAll(): void {
    for (const node of [...this.open.keys()]) this.closeTap(node);
  }

  /** Runs a cache write; publishes a new snapshot when it gave `key` its first entry. */
  private fill(key: string, write: () => void): void {
    const had = this.cache.get(key) !== undefined;
    write();
    if (had || this.cache.get(key) === undefined) return;
    this.snapshot = { ...this.snapshot, filled: this.snapshot.filled + 1 };
    for (const l of [...this.listeners]) l();
  }

  private publish(): void {
    const open = new Set(this.open.keys());
    const now = this.now();
    const busy = new Set<EntityId>();
    const busyReason = new Map<EntityId, string>();
    for (const [n, b] of this.busyAt)
      if (now - b.at < 60_000) {
        busy.add(n);
        busyReason.set(n, b.reason);
      }
    const prev = this.snapshot;
    if (sameSet(prev.open, open) && sameSet(prev.busy, busy) && sameReasons(prev.busyReason, busyReason)) return;
    this.snapshot = { open, busy, busyReason, cache: this.cache, filled: prev.filled };
    for (const l of [...this.listeners]) l();
  }

  dispose(): void {
    this.attach(null);
    this.blooms.clear();
    this.context = null;
    this.compositor?.dispose();
    this.compositor = null;
    this.cache.dispose();
  }
}

function sameReasons(a: ReadonlyMap<EntityId, string>, b: ReadonlyMap<EntityId, string>): boolean {
  if (a.size !== b.size) return false;
  for (const [k, v] of a) if (b.get(k) !== v) return false;
  return true;
}

function sameSet<T>(a: ReadonlySet<T>, b: ReadonlySet<T>): boolean {
  if (a.size !== b.size) return false;
  for (const x of a) if (!b.has(x)) return false;
  return true;
}

const hubs = new WeakMap<ShellServices, TapHub>();

/** The tap hub of this window (created on first use; snapshots persist in prefs). */
export function tapHubFor(services: ShellServices): TapHub {
  let h = hubs.get(services);
  if (h === undefined) {
    h = new TapHub({ snapshots: new SnapshotStore(services.prefs) });
    hubs.set(services, h);
  }
  return h;
}

function payloadOf(f: { readonly buffer: ArrayBuffer; readonly offset: number; readonly length: number }): Uint8Array {
  return new Uint8Array(f.buffer, f.offset, f.length);
}

/** The node tap transport of an engine connection (main-thread frames + the decode worker's kind-3 frames). */
export function connectionTapTransport(connection: {
  readonly client: {
    openStream: (spec: StreamSpec, listener?: (f: StreamFrameMsg) => void) => StreamLease;
    onStreamError: (fn: (spec: StreamSpec, err: unknown) => void) => () => void;
    onNotification: (fn: (method: string, params: unknown) => void) => () => void;
  };
  readonly decoder: { subscribe: (fn: (msg: DecoderOutMsg) => void) => () => void } | null;
}): TapTransport {
  return {
    openStream: (spec, onPayload) => {
      let lease: StreamLease | null = null;
      const unsubDecoder =
        connection.decoder?.subscribe((msg) => {
          if (msg.t !== 'frame' || msg.kind !== 3) return;
          if (lease !== null && msg.streamId === lease.streamId()) onPayload(payloadOf(msg));
        }) ?? null;
      const inner = connection.client.openStream(spec, (f) => {
        if (f.kind === 3) onPayload(payloadOf(f));
      });
      lease = inner;
      return {
        streamId: () => inner.streamId(),
        release: (opts) => {
          unsubDecoder?.();
          inner.release(opts);
        },
      };
    },
    onStreamError: (fn) => connection.client.onStreamError(fn),
    onStreamClosed: (fn) =>
      connection.client.onNotification((method, params) => {
        if (method !== 'stream.closed') return;
        const closed = parseStreamClosed(params);
        if (closed !== null) fn(closed);
      }),
  };
}

const NO_CHAIN: readonly EntityId[] = [];

/** Nominal card area at zoom 1 (px²) for the 07 §8.6 area term: header + thumbnail + ports. */
const CARD_AREA = 216 * 200;

/**
 * Drives the window's taps for the editor's target: the visible nodes are the
 * candidates; decisions every {@link DECISION_INTERVAL_MS}.
 */
export function useNodeTaps(target: GraphTarget | null, visible: readonly EntityId[]): NodeTapsState {
  const services = useServices();
  const hub = tapHubFor(services);
  const connection = useEngine().connection;
  const read = useGraphRead(target);
  const root = target?.root ?? null;
  const catalogue = useCatalogue(root);
  const types = useResolvedTypes(root);
  const store = graphStoreFor(services);
  // Inner nodes tap through `at` only when the engine negotiated `graph.at.v1` (M1c-C1 X1).
  const nativeAt = useGraphFeature(GRAPH_FEATURES.at);
  const chain = target?.chain ?? NO_CHAIN;
  const chainKey = chain.join('>');
  const inline = chain.length > 0 && !nativeAt;

  const transport = useMemo(() => (connection === null ? null : connectionTapTransport(connection)), [connection]);
  useEffect(() => {
    hub.attach(transport);
  }, [hub, transport]);

  const latest = useRef({ read, catalogue, types, visible, inline });
  useEffect(() => {
    latest.current = { read, catalogue, types, visible, inline };
  });

  useEffect(() => {
    if (root === null) {
      hub.setContext(null);
      return;
    }
    const at = chainKey === '' ? NO_CHAIN : chainKey.split('>');
    const sync = (): void => {
      hub.setContext({ graph: root, instance: instanceJson(store.getState().focusedInstance), at });
    };
    sync();
    return store.subscribe((s, prev) => {
      if (s.focusedInstance !== prev.focusedInstance) sync();
    });
  }, [hub, root, store, chainKey]);

  useEffect(() => {
    if (root === null) return;
    const decide = (): void => {
      const { read: r, catalogue: c, types: t, visible: v, inline: inner } = latest.current;
      if (r === null) return;
      const editor = store.getState();
      const candidates = inner
        ? []
        : tapCandidates({ graph: r.graph, catalogue: c, types: t, visible: v, editor, cardArea: CARD_AREA });
      const decision = decideTaps({
        now: performance.now(),
        candidates,
        open: hub.openNodes(),
        viewportSettledAt: editor.viewportSettledAt,
        gestureActive: gestureActive(editor),
        busy: hub.busyMap(),
        exists: new Set(r.graph.nodes.keys()),
      });
      if (decision !== null) {
        const want = desiredTaps({ now: performance.now(), candidates, busy: hub.busyMap() });
        hub.apply(want.filter((x) => decision.has(x.node)));
      }
      hub.restoreSnapshots(candidates.map((x) => ({ node: x.node, port: x.port })));
    };
    decide();
    const timer = setInterval(decide, DECISION_INTERVAL_MS);
    return () => {
      clearInterval(timer);
    };
  }, [hub, root, store]);

  return useSyncExternalStore(hub.subscribe, hub.getSnapshot, hub.getSnapshot);
}

/** The window's tap state without driving it (inspector, node cards). */
export function useTapState(): NodeTapsState {
  const hub = tapHubFor(useServices());
  return useSyncExternalStore(hub.subscribe, hub.getSnapshot, hub.getSnapshot);
}
