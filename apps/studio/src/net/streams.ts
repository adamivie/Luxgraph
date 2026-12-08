/**
 * Binary stream lifecycle (07 §5.1, 01 §10.8): `stream.open/close/update`,
 * refcounted by spec (identical specs share one engine stream), a 2 s close
 * grace to avoid open/close churn, re-open after a session loss, and frame
 * dispatch by stream id to the consumers of main-thread kinds (values, meters,
 * audio, telemetry_frames).
 *
 * The engine can also end a stream on its own (`stream.closed`, A2 deviation
 * 12: the tapped track or node was removed, the project closed). The stream's
 * leases then report {@link StreamEnd} and are never reopened; a later
 * `acquire` of the same spec opens a fresh stream.
 */

import { type StreamKindName } from '@/preview';

import { type StreamClosedMsg, type StreamClosedReason } from '@/gen/proto';
import { stableStringify } from './emitter';
import { type StreamFrameMsg } from './messages';
import { isRecord, isStreamOpenResult } from './protocol';
import { type TimerHandle, type Timers } from './rpc';
import { type RpcCall } from './subscriptions';

export interface StreamSpec {
  readonly kind: StreamKindName;
  readonly rate_hz: number;
  readonly params?: Readonly<Record<string, unknown>>;
}

export type FrameListener = (frame: StreamFrameMsg) => void;

/** Why the engine ended a stream (`stream.closed`), with its human-readable message. */
export interface StreamEnd {
  readonly reason: StreamClosedReason;
  readonly message: string;
}

const CLOSED_REASONS: ReadonlySet<string> = new Set<StreamClosedReason>(['target_removed', 'project_closed', 'failed']);

/** `stream.closed` params (01 §10.8 + A2 deviation 12), or false when malformed. */
export function isStreamClosedMsg(v: unknown): v is StreamClosedMsg {
  return (
    isRecord(v) &&
    typeof v['stream_id'] === 'number' &&
    typeof v['kind'] === 'string' &&
    typeof v['reason'] === 'string' &&
    CLOSED_REASONS.has(v['reason']) &&
    typeof v['message'] === 'string'
  );
}

export interface StreamLease {
  /** Current engine stream id, or null while not open. */
  readonly streamId: () => number | null;
  /**
   * Drops this reference. The stream closes after {@link STREAM_CLOSE_GRACE_MS} once unreferenced,
   * or at once with `immediate` (scarce engine resources such as the 8 `node_tap` preview slots,
   * where a lingering stream would refuse the next open).
   */
  readonly release: (opts?: { readonly immediate?: boolean }) => void;
}

/** A lease of the {@link StreamManager}: also tells when the engine ended the stream. */
export interface ManagedStreamLease extends StreamLease {
  /** Set once the engine ended the stream (`stream.closed`); the lease then stays closed. */
  readonly ended: () => StreamEnd | null;
  /** Called once when the engine ends the stream. Returns the unsubscribe function. */
  readonly onEnded: (listener: (end: StreamEnd) => void) => () => void;
}

export interface StreamEvents {
  /** A stream got a (new) engine id: the net worker / decoder must forget the old id's state. */
  readonly onOpened: (spec: StreamSpec, streamId: number) => void;
  /** A stream id is no longer valid. */
  readonly onClosed: (spec: StreamSpec, streamId: number) => void;
  readonly onError: (spec: StreamSpec, err: unknown) => void;
}

interface Entry {
  readonly key: string;
  readonly spec: StreamSpec;
  readonly listeners: Set<FrameListener>;
  refs: number;
  streamId: number | null;
  opening: boolean;
  /** Bumped when the session is lost, so a `stream.open` reply from the old session is ignored. */
  openGen: number;
  graceTimer: TimerHandle | null;
  /** The engine ended this stream: never reopened. */
  ended: StreamEnd | null;
  readonly endListeners: Set<(end: StreamEnd) => void>;
}

export const STREAM_CLOSE_GRACE_MS = 2000;

export class StreamManager {
  private readonly entries = new Map<string, Entry>();
  private readonly byId = new Map<number, Entry>();
  private connected = false;
  private readonly call: RpcCall;
  private readonly timers: Timers;
  private readonly events: StreamEvents;

  constructor(call: RpcCall, timers: Timers, events: StreamEvents) {
    this.call = call;
    this.timers = timers;
    this.events = events;
  }

  acquire(spec: StreamSpec, listener?: FrameListener): ManagedStreamLease {
    const key = stableStringify(spec);
    let e = this.entries.get(key);
    if (e === undefined) {
      e = {
        key,
        spec,
        listeners: new Set(),
        refs: 0,
        streamId: null,
        opening: false,
        openGen: 0,
        graceTimer: null,
        ended: null,
        endListeners: new Set(),
      };
      this.entries.set(key, e);
    }
    const entry = e;
    entry.refs++;
    if (listener !== undefined) entry.listeners.add(listener);
    if (entry.graceTimer !== null) {
      this.timers.clearTimeout(entry.graceTimer);
      entry.graceTimer = null;
    }
    if (this.connected && entry.streamId === null && !entry.opening) void this.open(entry);
    let released = false;
    return {
      streamId: () => entry.streamId,
      ended: () => entry.ended,
      onEnded: (l) => {
        entry.endListeners.add(l);
        return () => {
          entry.endListeners.delete(l);
        };
      },
      release: (opts) => {
        if (released) return;
        released = true;
        if (listener !== undefined) entry.listeners.delete(listener);
        entry.refs--;
        if (entry.refs === 0 && opts?.immediate === true) {
          this.close(entry);
        } else if (entry.refs === 0) {
          entry.graceTimer = this.timers.setTimeout(() => {
            entry.graceTimer = null;
            if (entry.refs === 0) this.close(entry);
          }, STREAM_CLOSE_GRACE_MS);
        }
      },
    };
  }

  /** Routes a main-thread frame to the consumers of its stream. Returns false for unknown stream ids. */
  dispatch(frame: StreamFrameMsg): boolean {
    const e = this.byId.get(frame.streamId);
    if (e === undefined) return false;
    for (const l of e.listeners) l(frame);
    return true;
  }

  /**
   * The engine ended a stream (`stream.closed`): forget its id without `stream.close` (the
   * engine already freed it), end its leases with the reason, and never reopen it. A later
   * `acquire` of the same spec opens a new stream. Returns false for unknown ids.
   */
  endedByEngine(msg: StreamClosedMsg): boolean {
    const e = this.byId.get(msg.stream_id);
    if (e === undefined) return false;
    this.byId.delete(msg.stream_id);
    e.streamId = null;
    e.opening = false;
    e.openGen++;
    const end: StreamEnd = { reason: msg.reason, message: msg.message };
    e.ended = end;
    if (this.entries.get(e.key) === e) this.entries.delete(e.key);
    if (e.graceTimer !== null) {
      this.timers.clearTimeout(e.graceTimer);
      e.graceTimer = null;
    }
    this.events.onClosed(e.spec, msg.stream_id);
    for (const l of [...e.endListeners]) l(end);
    e.endListeners.clear();
    return true;
  }

  /** Asks the engine for a keyframe (07 §5.2, R3). Callers rate-limit (the decoder does, 1/s). */
  requestKeyframe(streamId: number): void {
    if (!this.connected || !this.byId.has(streamId)) return;
    void this.call('stream.update', { stream_id: streamId, force_keyframe: true }).catch((err: unknown) => {
      const e = this.byId.get(streamId);
      if (e !== undefined) this.events.onError(e.spec, err);
    });
  }

  /** Changes a stream's parameters (rate, decimation, format …). */
  async update(spec: StreamSpec, params: Readonly<Record<string, unknown>>): Promise<void> {
    const e = this.entries.get(stableStringify(spec));
    if (e === undefined || e.streamId === null) return;
    await this.call('stream.update', { stream_id: e.streamId, ...params });
  }

  openCount(): number {
    return this.byId.size;
  }

  /** New server session: every stream must be opened again (ids are per session). */
  async establishAll(): Promise<void> {
    this.connected = true;
    this.forgetIds();
    await Promise.all([...this.entries.values()].filter((e) => e.refs > 0).map((e) => this.open(e)));
  }

  /** Session resumed: the engine re-established the streams with their ids (01 §10.9). */
  resumed(): void {
    this.connected = true;
  }

  disconnected(): void {
    this.connected = false;
  }

  sessionLost(): void {
    this.forgetIds();
  }

  private forgetIds(): void {
    for (const e of this.entries.values()) {
      if (e.streamId !== null) {
        this.byId.delete(e.streamId);
        this.events.onClosed(e.spec, e.streamId);
        e.streamId = null;
      }
      e.opening = false;
      e.openGen++;
    }
    // Entries fully released during the outage are dropped now.
    for (const [k, e] of this.entries) {
      if (e.refs === 0) {
        if (e.graceTimer !== null) this.timers.clearTimeout(e.graceTimer);
        this.entries.delete(k);
      }
    }
  }

  private async open(e: Entry): Promise<void> {
    e.opening = true;
    const gen = e.openGen;
    try {
      const res = await this.call('stream.open', { kind: e.spec.kind, rate_hz: e.spec.rate_hz, params: e.spec.params });
      if (!isStreamOpenResult(res)) throw new TypeError('stream.open: result has no numeric stream_id');
      const id = res.stream_id;
      if (gen !== e.openGen || this.entries.get(e.key) !== e) {
        // Session lost or entry dropped while opening: this id is stale or unwanted.
        if (this.connected && this.entries.get(e.key) !== e) {
          void this.call('stream.close', { stream_id: id }).catch(() => undefined);
        }
        return;
      }
      e.opening = false;
      e.streamId = id;
      this.byId.set(id, e);
      this.events.onOpened(e.spec, id);
      if (e.refs === 0 && e.graceTimer === null) this.close(e);
    } catch (err) {
      if (gen === e.openGen) e.opening = false;
      if (this.connected) this.events.onError(e.spec, err);
    }
  }

  private close(e: Entry): void {
    // An entry the engine ended is no longer in the map (a newer one may hold its key).
    if (this.entries.get(e.key) === e) this.entries.delete(e.key);
    if (e.streamId === null) return;
    const id = e.streamId;
    e.streamId = null;
    this.byId.delete(id);
    this.events.onClosed(e.spec, id);
    if (this.connected) {
      void this.call('stream.close', { stream_id: id }).catch((err: unknown) => {
        this.events.onError(e.spec, err);
      });
    }
  }
}
