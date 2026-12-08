/**
 * Gestures from the client's side (07 §4.7, implementing 01 §5.5/§6.6).
 *
 * - pointerdown: a local override is shown immediately; in edit mode
 *   `gesture.begin` is sent (its `owned[]`/`preempted[]` reply is handled
 *   asynchronously).
 * - pointermove: the override updates this frame; values are coalesced by
 *   {@link LiveSender} into ONE `live.set {items}` notification per animation
 *   frame for all moved paths (multi-touch included).
 * - pointerup: the sender is flushed; in edit mode `gesture.end {commit: true,
 *   final}` makes one undo entry; the override is held until the readback
 *   agrees or max(300 ms, 2 × RTT) passes.
 * - Escape: `gesture.end {commit: false}`, override dropped (value snaps back).
 * - `gesture.preempted`: sending stops for that path, override dropped, the
 *   holder (by name) is exposed for 2 s; the rest of that drag sends nothing.
 * - Wheel / keyboard nudges: an implicit gesture ended after 800 ms idle, so
 *   ten wheel ticks make one undo entry.
 * - Disconnect mid-drag: edit mode drops the override (the engine reverts the
 *   value after its 2 s grace); show mode keeps the value (it was never a doc
 *   change) and settles against the readback after reconnect.
 */

import { type ClientId, type GestureId, type GestureBeginResult, isGestureBeginResult, type ParamPath } from '@/net';

import { type FrameScheduler } from './frameScheduler';
import { type LiveBus } from './liveBus';

export type SessionMode = 'edit' | 'show';

export type GestureState =
  | { readonly kind: 'idle' }
  | {
      readonly kind: 'active';
      readonly id: GestureId;
      readonly paths: readonly ParamPath[];
      readonly start: readonly number[];
      readonly last: readonly number[];
      readonly mode: SessionMode;
      readonly owned: readonly boolean[];
    }
  | {
      readonly kind: 'preempted';
      readonly id: GestureId;
      readonly by: ClientId;
      /** The new holder's display name (07 §4.7 "Held by …"). */
      readonly byName: string;
      readonly path: ParamPath;
    }
  | { readonly kind: 'ending'; readonly id: GestureId; readonly commit: boolean };

/** The engine calls the gesture controller needs (an `EngineClient` satisfies it). */
export interface GestureTransport {
  readonly request: (method: string, params: unknown) => Promise<unknown>;
  readonly notify: (method: string, params: unknown) => boolean;
}

export interface GestureDeps {
  readonly transport: GestureTransport;
  readonly bus: LiveBus;
  readonly scheduler: FrameScheduler;
  readonly mode: () => SessionMode;
  readonly rttMs: () => number;
  readonly now?: () => number;
  readonly newId?: () => GestureId;
  readonly setTimer?: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  readonly clearTimer?: (h: ReturnType<typeof setTimeout>) => void;
}

export const SETTLE_MIN_MS = 300;
export const IMPLICIT_IDLE_MS = 800;
export const PREEMPTED_DISPLAY_MS = 2000;

/** Coalesces live values into one `live.set {items}` notification per frame (07 §4.7). */
export class LiveSender {
  private readonly queued = new Map<ParamPath, number>();
  private scheduled = false;
  private readonly transport: GestureTransport;
  private readonly scheduler: FrameScheduler;
  /** Notifications sent / batches dropped while not live (07 §4.2: live ops are dropped). */
  sent = 0;
  dropped = 0;

  constructor(transport: GestureTransport, scheduler: FrameScheduler) {
    this.transport = transport;
    this.scheduler = scheduler;
  }

  queue(path: ParamPath, value: number): void {
    this.queued.set(path, value);
    if (!this.scheduled) {
      this.scheduled = true;
      this.scheduler.schedule('sync', this.flush);
    }
  }

  /** Stop sending a path (preempted / cancelled). */
  forget(path: ParamPath): void {
    this.queued.delete(path);
  }

  readonly flush = (): void => {
    this.scheduled = false;
    if (this.queued.size === 0) return;
    const items = [...this.queued].map(([path, value]) => ({ path, value }));
    this.queued.clear();
    if (this.transport.notify('live.set', { items })) this.sent++;
    else this.dropped++;
  };
}

/** Largest gesture id that is still an exact JSON number (2⁵³ − 1). */
const MAX_GESTURE_ID = Number.MAX_SAFE_INTEGER;

/**
 * Gesture ids are `u64` on the wire (`lux-api` `GestureBegin.gesture`). Each
 * client page starts at a random 52-bit offset (so ids from a reloaded page or a
 * second tab never collide with a still-open gesture) and counts up from there.
 */
let gestureCounter = -1;

/** The next client-chosen gesture id: a positive safe integer, unique within this page. */
export function newGestureId(random: (n: number) => Uint8Array = randomBytes): GestureId {
  if (gestureCounter < 0 || gestureCounter >= MAX_GESTURE_ID) {
    const b = random(7);
    // 52 random bits: 6 full bytes + 4 bits; leaves 2⁵² ids of headroom below MAX_SAFE_INTEGER.
    let seed = 0;
    for (let i = 0; i < 6; i++) seed = seed * 256 + (b[i] ?? 0);
    seed = seed * 16 + ((b[6] ?? 0) & 0x0f);
    gestureCounter = seed;
  }
  gestureCounter += 1;
  return gestureCounter;
}

function randomBytes(n: number): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(n));
}

interface Active {
  readonly key: string;
  readonly id: GestureId;
  readonly paths: ParamPath[];
  readonly start: number[];
  readonly last: number[];
  readonly mode: SessionMode;
  owned: readonly boolean[];
  /** Paths no longer sent (preempted). */
  readonly stopped: Set<ParamPath>;
  implicitTimer: ReturnType<typeof setTimeout> | null;
}

export class GestureController {
  private readonly active = new Map<string, Active>();
  private readonly states = new Map<string, GestureState>();
  /** Keys whose pointer gesture was taken over: no implicit restart until the pointer is released. */
  private readonly taken = new Set<string>();
  private readonly listeners = new Set<(key: string, s: GestureState) => void>();
  readonly sender: LiveSender;
  private readonly deps: GestureDeps;
  private readonly now: () => number;
  private readonly newId: () => GestureId;
  private readonly setTimer: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  private readonly clearTimer: (h: ReturnType<typeof setTimeout>) => void;

  constructor(deps: GestureDeps) {
    this.deps = deps;
    this.sender = new LiveSender(deps.transport, deps.scheduler);
    this.now = deps.now ?? (() => performance.now());
    this.newId = deps.newId ?? (() => newGestureId());
    this.setTimer = deps.setTimer ?? ((cb, ms) => setTimeout(cb, ms));
    this.clearTimer =
      deps.clearTimer ??
      ((h) => {
        clearTimeout(h);
      });
  }

  /** Gesture state for a pointer/widget key (`idle` when none). */
  state(key: string): GestureState {
    return this.states.get(key) ?? { kind: 'idle' };
  }

  onChange(cb: (key: string, s: GestureState) => void): () => void {
    this.listeners.add(cb);
    return () => {
      this.listeners.delete(cb);
    };
  }

  /**
   * pointerdown. `key` identifies the pointer (multi-touch: one gesture per
   * pointer id); `start` are the current display values of `paths`.
   */
  begin(key: string, paths: readonly ParamPath[], start: readonly number[]): GestureId {
    if (this.active.has(key)) this.end(key, true);
    this.taken.delete(key);
    const id = this.newId();
    const mode = this.deps.mode();
    const g: Active = {
      key,
      id,
      paths: [...paths],
      start: [...start],
      last: [...start],
      mode,
      owned: paths.map(() => true),
      stopped: new Set(),
      implicitTimer: null,
    };
    this.active.set(key, g);
    paths.forEach((p, i) => {
      this.deps.bus.setLocal(p, start[i] ?? Number.NaN, id);
    });
    if (mode === 'edit') {
      this.deps.transport.request('gesture.begin', { gesture: id, paths: g.paths }).then(
        (res) => {
          this.onBeginReply(g, res);
        },
        () => {
          // Not connected / refused: the values still echo locally; `live.set` is dropped while offline.
        },
      );
    }
    this.publish(g);
    return id;
  }

  /** pointermove: new values for the gesture's paths (same order as `begin`). */
  update(key: string, values: readonly number[]): void {
    const g = this.active.get(key);
    if (g === undefined) return;
    g.paths.forEach((p, i) => {
      const v = values[i];
      if (v === undefined || g.stopped.has(p)) return;
      g.last[i] = v;
      this.deps.bus.setLocal(p, v, g.id);
      this.sender.queue(p, v);
    });
    this.publish(g);
  }

  /**
   * True from a preemption of `key`'s gesture until its pointer is released
   * (`end`) or a new pointerdown (`begin`): further moves of the same drag must
   * not start a new gesture and take the control back (07 §4.7).
   */
  wasTaken(key: string): boolean {
    return this.taken.has(key);
  }

  /** pointerup (`commit = true`) or Escape (`commit = false`). */
  end(key: string, commit: boolean): void {
    this.taken.delete(key);
    const g = this.active.get(key);
    if (g === undefined) return;
    this.active.delete(key);
    if (g.implicitTimer !== null) this.clearTimer(g.implicitTimer);
    this.sender.flush();
    this.setState(key, { kind: 'ending', id: g.id, commit });
    const sentPaths = g.paths.filter((p) => !g.stopped.has(p));
    if (g.mode === 'edit') {
      const final: Record<ParamPath, number> = {};
      g.paths.forEach((p, i) => {
        if (!g.stopped.has(p)) final[p] = g.last[i] ?? Number.NaN;
      });
      this.deps.transport
        .request('gesture.end', commit ? { gesture: g.id, commit, final } : { gesture: g.id, commit })
        .catch(() => undefined);
    } else if (!commit) {
      // Show mode Esc: release the live override so the value returns to the doc value.
      for (const p of sentPaths) this.deps.transport.notify('live.release', { path: p });
    }
    if (commit) {
      const until = this.now() + Math.max(SETTLE_MIN_MS, 2 * this.deps.rttMs());
      for (const p of sentPaths) this.deps.bus.settleLocal(p, g.id, until);
    } else {
      for (const p of g.paths) {
        this.sender.forget(p);
        this.deps.bus.clearLocal(p, g.id);
      }
    }
    this.setState(key, { kind: 'idle' });
  }

  /**
   * Wheel / keyboard nudge (no pointerdown): an implicit gesture that ends
   * (commit) after 800 ms without further nudges.
   */
  nudge(key: string, path: ParamPath, value: number, current: number): void {
    let g = this.active.get(key);
    if (g?.paths.length !== 1 || g.paths[0] !== path) {
      this.begin(key, [path], [current]);
      g = this.active.get(key);
    }
    if (g === undefined) return;
    this.update(key, [value]);
    if (g.implicitTimer !== null) this.clearTimer(g.implicitTimer);
    const gesture = g;
    g.implicitTimer = this.setTimer(() => {
      gesture.implicitTimer = null;
      if (this.active.get(key) === gesture) this.end(key, true);
    }, IMPLICIT_IDLE_MS);
  }

  /**
   * `gesture.preempted {gesture, path, by, by_name}` notification. The engine
   * names the preempted gesture by its id; older engines sent `gesture: 0`
   * (our ids start above 0), which matches the gesture driving `path`.
   */
  onPreempted(gesture: GestureId, path: ParamPath, by: ClientId, byName: string): void {
    for (const g of [...this.active.values()]) {
      if ((gesture !== 0 && g.id !== gesture) || !g.paths.includes(path)) continue;
      this.preemptPath(g, path, by, byName);
    }
  }

  /** The connection dropped: apply the disconnect policy per mode (07 §4.7, 01 §6.6). */
  onDisconnected(): void {
    for (const [key, g] of [...this.active]) {
      this.active.delete(key);
      if (g.implicitTimer !== null) this.clearTimer(g.implicitTimer);
      for (const p of g.paths) {
        this.sender.forget(p);
        if (g.mode === 'edit') this.deps.bus.clearLocal(p, g.id);
        else this.deps.bus.settleLocal(p, g.id, this.now() + PREEMPTED_DISPLAY_MS);
      }
      this.setState(key, { kind: 'idle' });
    }
  }

  private onBeginReply(g: Active, reply: unknown): void {
    if (!isGestureBeginResult(reply)) return;
    const res: GestureBeginResult = reply;
    g.owned = res.owned;
    res.owned.forEach((o, i) => {
      const p = g.paths[i];
      const holder = res.preempted[0] ?? -1;
      if (!o && p !== undefined) this.preemptPath(g, p, holder, `client ${String(holder)}`);
    });
    if (this.active.get(g.key) === g) this.publish(g);
  }

  private preemptPath(g: Active, path: ParamPath, by: ClientId, byName: string): void {
    g.stopped.add(path);
    this.sender.forget(path);
    this.deps.bus.clearLocal(path, g.id);
    this.setState(g.key, { kind: 'preempted', id: g.id, by, byName, path });
    const key = g.key;
    this.setTimer(() => {
      const s = this.states.get(key);
      if (s?.kind === 'preempted' && s.id === g.id) {
        // Drop the preempted display first, or publish() would keep it.
        this.states.delete(key);
        if (this.active.get(key) === g) this.publish(g);
        else this.setState(key, { kind: 'idle' });
      }
    }, PREEMPTED_DISPLAY_MS);
    // A gesture whose every path is taken is over for this client (its drag stays dead until release).
    if (g.paths.every((p) => g.stopped.has(p)) && this.active.get(g.key) === g) {
      this.active.delete(g.key);
      this.taken.add(g.key);
      if (g.implicitTimer !== null) this.clearTimer(g.implicitTimer);
    }
  }

  private publish(g: Active): void {
    const s = this.states.get(g.key);
    if (s?.kind === 'preempted' && s.id === g.id) return; // keep showing the holder for 2 s
    this.setState(g.key, {
      kind: 'active',
      id: g.id,
      paths: g.paths,
      start: g.start,
      last: [...g.last],
      mode: g.mode,
      owned: g.owned,
    });
  }

  private setState(key: string, s: GestureState): void {
    if (s.kind === 'idle') this.states.delete(key);
    else this.states.set(key, s);
    for (const l of [...this.listeners]) l(key, s);
  }
}
