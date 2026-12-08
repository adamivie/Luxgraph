/**
 * LiveBus (07 §4.6): high-rate live values outside React render.
 *
 * Faders, knobs, meters and anything driven by ControlState live here, not in
 * Zustand. Values arrive from the `values` stream (01 §10.8 kind 4), `meters`,
 * `audio` and `live.state`; subscribers are notified at most once per
 * animation frame (in the scheduler's `draw` phase), and continuously animated
 * widgets register an imperative draw callback instead of subscribing.
 *
 * Local gesture overrides are keyed by `ParamPath` (not `SlotId`) so a gesture
 * survives an epoch change that renumbers slots (07 §4.6 "Epoch changes").
 *
 * Fallback path of 07 §5.6: values are posted per stream message (≤ 30/s per
 * stream) rather than written into a `SharedArrayBuffer` by the net worker.
 */

import { type CtlSlotsMsg, type GestureId, type ParamPath, type TrackSessionMsg } from '@/net';
import {
  type AudioFeatures,
  createAudioFeatures,
  decodeAudio,
  decodeMeters,
  decodeValues,
  type LivePayloadError,
  type ValuesSink,
} from '@/preview';

import { type FrameScheduler } from './frameScheduler';
import { TransportModel } from './transport';

export interface LocalOverride {
  value: number;
  /** Gesture id holding the value. */
  readonly gesture: GestureId;
  readonly since: number;
  /** After release: hold until readback agrees or this local time passes (07 §4.7). */
  settleUntil?: number;
}

export type Unsubscribe = () => void;

/** One track's clip playback (the `live.state` session grid, 01 §10.6), normalised. */
export interface TrackSession {
  readonly track: string;
  /** Playing slot (0-based), or null. */
  readonly playing: number | null;
  /** Slot waiting for its quantize grid line, or null. */
  readonly queued: number | null;
  /** A stop is waiting for its grid line. */
  readonly stopping: boolean;
  /** Transport beat of the pending launch or stop, or null. */
  readonly queuedAtBeat: number | null;
}

const NO_SESSION: ReadonlyMap<string, TrackSession> = new Map();

function normaliseSession(m: TrackSessionMsg): TrackSession {
  return {
    track: m.track,
    playing: m.playing ?? null,
    queued: m.queued ?? null,
    stopping: m.stopping === true,
    queuedAtBeat: m.queued_at_beat ?? null,
  };
}

function sameSession(a: TrackSession, b: TrackSession | undefined): boolean {
  return (
    b !== undefined &&
    a.playing === b.playing &&
    a.queued === b.queued &&
    a.stopping === b.stopping &&
    a.queuedAtBeat === b.queuedAtBeat
  );
}

/** |resolved − local| below this counts as "readback agrees" when settling. */
export const SETTLE_EPSILON = 1e-4;

export class LiveBus {
  epoch = 0;
  /** Resolved scalar value per SlotId (NaN until the first values frame). */
  resolved = new Float32Array(0);
  /** Bit per slot: live override active (from `live.state` overrides). */
  liveMask = new Uint32Array(0);
  /** SlotId → [x, y, z, w] for vector/colour slots. */
  readonly vec = new Map<number, Float32Array>();
  meters = new Float32Array(0);
  readonly audio: AudioFeatures = createAudioFeatures();
  readonly transport = new TransportModel();
  readonly local = new Map<ParamPath, LocalOverride>();
  /** Clip playback per content track (`live.state.session`); replaced on change only. */
  private sessionMap: ReadonlyMap<string, TrackSession> = NO_SESSION;
  private readonly sessionSubs = new Set<() => void>();

  private pathToSlot = new Map<ParamPath, number>();
  private slotToPath: ParamPath[] = [];
  private readonly slotSubs = new Map<number, Set<() => void>>();
  private readonly pathSubs = new Map<ParamPath, Set<() => void>>();
  private readonly dirtySlots = new Set<number>();
  private readonly dirtyPaths = new Set<ParamPath>();
  private readonly demand = new Set<(subscribers: number) => void>();
  private notifyScheduled = false;
  private readonly scheduler: FrameScheduler;
  private readonly now: () => number;

  private readonly sink: ValuesSink = {
    scalar: (slot, value) => {
      if (slot >= this.resolved.length) return;
      this.resolved[slot] = value;
      this.touchSlot(slot);
    },
    vector: (slot, x, y, z, w) => {
      if (slot >= this.resolved.length) return;
      let v = this.vec.get(slot);
      if (v === undefined) {
        v = new Float32Array(4);
        this.vec.set(slot, v);
      }
      v[0] = x;
      v[1] = y;
      v[2] = z;
      v[3] = w;
      this.resolved[slot] = x;
      this.touchSlot(slot);
    },
  };

  constructor(scheduler: FrameScheduler, now: () => number = () => performance.now()) {
    this.scheduler = scheduler;
    this.now = now;
  }

  // ---------------------------------------------------------------- slot index (ctl.slots)

  /** Rebuilds the slot index for a new epoch (07 §4.6); values read NaN until the next values frame. */
  setSlots(msg: CtlSlotsMsg): void {
    this.epoch = msg.epoch;
    let max = -1;
    for (const s of msg.slots) max = Math.max(max, s.slot);
    const n = max + 1;
    this.pathToSlot = new Map(msg.slots.map((s) => [s.path, s.slot]));
    this.slotToPath = new Array<ParamPath>(n).fill('');
    for (const s of msg.slots) this.slotToPath[s.slot] = s.path;
    this.resolved = new Float32Array(n).fill(Number.NaN);
    this.liveMask = new Uint32Array(Math.ceil(n / 32));
    this.vec.clear();
    // Every path subscriber may now map to a different slot (or none).
    for (const p of this.pathSubs.keys()) this.dirtyPaths.add(p);
    for (const s of this.slotSubs.keys()) this.dirtySlots.add(s);
    this.scheduleNotify();
  }

  slotOf(path: ParamPath): number | undefined {
    return this.pathToSlot.get(path);
  }

  pathOf(slot: number): ParamPath | undefined {
    const p = this.slotToPath[slot];
    return p === undefined || p === '' ? undefined : p;
  }

  // ---------------------------------------------------------------- reads

  /** Display value of a slot: a local gesture override wins, else the resolved value (NaN if unknown). */
  read(slot: number): number {
    const path = this.slotToPath[slot];
    if (path !== undefined && path !== '') {
      const o = this.local.get(path);
      if (o !== undefined) return o.value;
    }
    return this.resolved[slot] ?? Number.NaN;
  }

  /** Display value by path; NaN when the path has no slot in this epoch and no local override. */
  readPath(path: ParamPath): number {
    const o = this.local.get(path);
    if (o !== undefined) return o.value;
    const slot = this.pathToSlot.get(path);
    return slot === undefined ? Number.NaN : (this.resolved[slot] ?? Number.NaN);
  }

  isLive(slot: number): boolean {
    return (((this.liveMask[slot >>> 5] ?? 0) >>> (slot & 31)) & 1) === 1;
  }

  /** True while the engine holds a live override on `path` (07 §4.7 live badge). */
  isLivePath(path: ParamPath): boolean {
    const slot = this.pathToSlot.get(path);
    return slot !== undefined && this.isLive(slot);
  }

  // ---------------------------------------------------------------- session grid (clips)

  /** The latest clip playback per track; the same object until something changes. */
  session(): ReadonlyMap<string, TrackSession> {
    return this.sessionMap;
  }

  /**
   * Session grid from `live.state` (document track order). Listeners run
   * synchronously, only when a track's playback changed (`live.state` also
   * carries the ≤ 30/s transport).
   */
  setSession(tracks: readonly TrackSessionMsg[]): void {
    const next = new Map<string, TrackSession>();
    let changed = tracks.length !== this.sessionMap.size;
    for (const t of tracks) {
      const n = normaliseSession(t);
      next.set(n.track, n);
      if (!sameSession(n, this.sessionMap.get(n.track))) changed = true;
    }
    if (!changed) return;
    this.sessionMap = next.size === 0 ? NO_SESSION : next;
    for (const cb of [...this.sessionSubs]) cb();
  }

  onSession(cb: () => void): Unsubscribe {
    this.sessionSubs.add(cb);
    return () => {
      this.sessionSubs.delete(cb);
    };
  }

  // ---------------------------------------------------------------- writes from streams

  /** Applies a `values` frame payload. Returns the entry count or the decode error. */
  applyValues(bytes: Uint8Array, offset: number, length: number): number | LivePayloadError {
    const r = decodeValues(bytes, offset, length, this.sink);
    if (typeof r === 'number') this.settleAgainstReadback();
    return r;
  }

  applyMeters(bytes: Uint8Array, offset: number, length: number): number | LivePayloadError {
    if (length / 4 > this.meters.length) this.meters = new Float32Array(length / 4);
    return decodeMeters(bytes, offset, length, this.meters);
  }

  applyAudio(bytes: Uint8Array, offset: number, length: number): LivePayloadError | null {
    return decodeAudio(bytes, offset, length, this.audio);
  }

  /**
   * Live overrides from `live.state` as the engine sends them
   * (`lux-api` `LiveStateMsg.live_slots`: slot ids of the message's `epoch`).
   * Slot ids are only meaningful against the same epoch's `ctl.slots`; a
   * message from another epoch is ignored (the next one after `ctl.slots`
   * catches up, ≤ 30/s).
   */
  setLiveSlots(epoch: number, slots: readonly number[]): boolean {
    if (epoch !== this.epoch) return false;
    this.liveMask.fill(0);
    const n = this.liveMask.length * 32;
    for (const slot of slots) {
      if (!Number.isInteger(slot) || slot < 0 || slot >= n) continue;
      this.liveMask[slot >>> 5] = ((this.liveMask[slot >>> 5] ?? 0) | (1 << (slot & 31))) >>> 0;
    }
    for (const s of this.slotSubs.keys()) this.dirtySlots.add(s);
    for (const p of this.pathSubs.keys()) this.dirtyPaths.add(p);
    this.scheduleNotify();
    return true;
  }

  /** Live overrides from `live.state` (paths with an active live value). */
  setLiveOverrides(paths: readonly ParamPath[]): void {
    this.liveMask.fill(0);
    for (const p of paths) {
      const slot = this.pathToSlot.get(p);
      if (slot !== undefined) this.liveMask[slot >>> 5] = ((this.liveMask[slot >>> 5] ?? 0) | (1 << (slot & 31))) >>> 0;
    }
    for (const s of this.slotSubs.keys()) this.dirtySlots.add(s);
    for (const p of this.pathSubs.keys()) this.dirtyPaths.add(p);
    this.scheduleNotify();
  }

  // ---------------------------------------------------------------- local overrides (gestures)

  setLocal(path: ParamPath, value: number, gesture: GestureId): void {
    const o = this.local.get(path);
    if (o?.gesture === gesture) {
      o.value = value;
      delete o.settleUntil;
    } else {
      this.local.set(path, { value, gesture, since: this.now() });
    }
    this.touchPath(path);
  }

  /** Hold the local value until the readback agrees or `untilMs` passes (07 §4.7 pointerup). */
  settleLocal(path: ParamPath, gesture: GestureId, untilMs: number): void {
    const o = this.local.get(path);
    if (o?.gesture !== gesture) return;
    o.settleUntil = untilMs;
    this.settleAgainstReadback();
    if (this.local.has(path)) this.scheduleSettleCheck();
  }

  /** Drops a gesture's override (cancel, preemption, edit-mode disconnect); no-op if another gesture holds it. */
  clearLocal(path: ParamPath, gesture?: GestureId): void {
    const o = this.local.get(path);
    if (o === undefined || (gesture !== undefined && o.gesture !== gesture)) return;
    this.local.delete(path);
    this.touchPath(path);
  }

  // ---------------------------------------------------------------- subscriptions

  /** Notified (in rAF batches) when the slot's display value may have changed. */
  subscribe(slot: number, cb: () => void): Unsubscribe {
    return this.addSub(this.slotSubs, slot, cb);
  }

  /** Like {@link subscribe} but by path; follows the path across epoch changes. */
  subscribePath(path: ParamPath, cb: () => void): Unsubscribe {
    return this.addSub(this.pathSubs, path, cb);
  }

  /** Called with the total subscriber count when it changes from/to 0 (drives the `values` stream). */
  onDemand(cb: (subscribers: number) => void): Unsubscribe {
    this.demand.add(cb);
    return () => {
      this.demand.delete(cb);
    };
  }

  get subscriberCount(): number {
    let n = 0;
    for (const s of this.slotSubs.values()) n += s.size;
    for (const s of this.pathSubs.values()) n += s.size;
    return n;
  }

  // ---------------------------------------------------------------- internals

  private addSub<K>(map: Map<K, Set<() => void>>, key: K, cb: () => void): Unsubscribe {
    const before = this.subscriberCount;
    let set = map.get(key);
    if (set === undefined) {
      set = new Set();
      map.set(key, set);
    }
    set.add(cb);
    if (before === 0) for (const d of this.demand) d(1);
    let done = false;
    return () => {
      if (done) return;
      done = true;
      set.delete(cb);
      if (set.size === 0) map.delete(key);
      if (this.subscriberCount === 0) for (const d of this.demand) d(0);
    };
  }

  private touchSlot(slot: number): void {
    if (this.slotSubs.has(slot)) this.dirtySlots.add(slot);
    const p = this.slotToPath[slot];
    if (p !== undefined && p !== '' && this.pathSubs.has(p)) this.dirtyPaths.add(p);
    this.scheduleNotify();
  }

  private touchPath(path: ParamPath): void {
    if (this.pathSubs.has(path)) this.dirtyPaths.add(path);
    const slot = this.pathToSlot.get(path);
    if (slot !== undefined && this.slotSubs.has(slot)) this.dirtySlots.add(slot);
    this.scheduleNotify();
  }

  private readonly notify = (): void => {
    this.notifyScheduled = false;
    this.expireSettled();
    const slots = [...this.dirtySlots];
    const paths = [...this.dirtyPaths];
    this.dirtySlots.clear();
    this.dirtyPaths.clear();
    for (const s of slots) for (const cb of [...(this.slotSubs.get(s) ?? [])]) cb();
    for (const p of paths) for (const cb of [...(this.pathSubs.get(p) ?? [])]) cb();
  };

  private scheduleNotify(): void {
    if (this.notifyScheduled || (this.dirtySlots.size === 0 && this.dirtyPaths.size === 0)) return;
    this.notifyScheduled = true;
    this.scheduler.schedule('draw', this.notify);
  }

  private settleCheckScheduled = false;
  private readonly settleCheck = (): void => {
    this.settleCheckScheduled = false;
    this.expireSettled();
    if ([...this.local.values()].some((o) => o.settleUntil !== undefined)) this.scheduleSettleCheck();
  };

  private scheduleSettleCheck(): void {
    if (this.settleCheckScheduled) return;
    this.settleCheckScheduled = true;
    this.scheduler.schedule('draw', this.settleCheck);
  }

  /** Releases settling overrides whose readback agrees (07 §4.7). */
  private settleAgainstReadback(): void {
    for (const [path, o] of this.local) {
      if (o.settleUntil === undefined) continue;
      const slot = this.pathToSlot.get(path);
      const r = slot === undefined ? Number.NaN : (this.resolved[slot] ?? Number.NaN);
      if (Math.abs(r - o.value) < SETTLE_EPSILON) {
        this.local.delete(path);
        this.touchPath(path);
      }
    }
  }

  private expireSettled(): void {
    const t = this.now();
    for (const [path, o] of this.local) {
      if (o.settleUntil !== undefined && t >= o.settleUntil) {
        this.local.delete(path);
        this.touchPath(path);
      }
    }
  }
}
