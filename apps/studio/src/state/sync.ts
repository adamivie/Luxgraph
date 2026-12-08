/**
 * The sync layer (07 §3.4, §4): connects an {@link EngineClient} to the store,
 * the LiveBus and the gesture controller.
 *
 * - Connection state and session → `conn` slice.
 * - Snapshots → `doc.resetFromSnapshot`; `doc.patch` → queued and applied once
 *   per animation frame in one commit; a gap or an unappliable patch →
 *   `client.resync('gap')` (07 §4.4).
 * - `diag`, `history.changed`, `engine.status` → their slices; `ctl.slots`,
 *   `live.state` and the `values`/`meters`/`audio` streams → LiveBus;
 *   `gesture.preempted` → gestures.
 * - Edits: {@link EngineSync.submit} sends `cmd.apply`, tracks the pending op
 *   (prediction / ghost) and settles it on confirmation, rejection or loss.
 * - The `values` stream is open exactly while some widget subscribes to the
 *   LiveBus (07 §5.1 "any visible live widget").
 */

import { type Draft } from 'immer';

import {
  type ApplyResult,
  type Command,
  type EngineClient,
  type GroupRef,
  isCtlSlotsMsg,
  isDiagMsg,
  isDocPatch,
  isEngineStatus,
  isGesturePreemptedMsg,
  isHistoryChangedMsg,
  isClientErrorMsg,
  isLiveStateMsg,
  type ClientErrorMsg,
  LuxRpcError,
  type DocPatch,
  type StreamFrameMsg,
  type StreamLease,
  type SubSpec,
} from '@/net';
import { Lxb1Kind } from '@/preview';

import { type CanonicalDoc, type GhostSpec } from './doc';
import { type FrameScheduler } from './frameScheduler';
import { GestureController, type SessionMode } from './gestures';
import { LiveBus } from './liveBus';
import { type StudioStore } from './store';

/** Topics the main window subscribes to (unfiltered, 07 §4.4). */
export const DEFAULT_TOPICS: readonly SubSpec[] = [
  { topic: 'doc.patch' },
  { topic: 'doc.reset' },
  { topic: 'history.changed' },
  { topic: 'diag' },
  { topic: 'ctl.slots' },
  { topic: 'live.state' },
  // Not pushed without a subscription (`hub.rs` broadcasts by topic); delivered at once on subscribe.
  { topic: 'engine.status' },
];

export const VALUES_STREAM_RATE_HZ = 30;

export interface EditRequest {
  readonly commands: readonly Command[];
  readonly label: string;
  /** Whitelisted ops only (07 §4.5): applied to the view until confirmed. */
  readonly predict?: (draft: Draft<CanonicalDoc>) => void;
  /** Structural ops: what to draw until confirmed. */
  readonly ghost?: GhostSpec;
  readonly undo?: 'record' | 'skip';
  /** Open gesture/transaction the commands join (one undo entry per gesture; 01 §6.5). */
  readonly group?: GroupRef;
}

export interface EngineSync {
  readonly bus: LiveBus;
  readonly gestures: GestureController;
  /**
   * Sends a document edit. Resolves with the engine's result or rejects with a
   * `LuxRpcError` (the op is already dropped from `pending` and recorded in
   * `doc.errors` for the inline error / toast).
   */
  readonly submit: (edit: EditRequest) => Promise<ApplyResult>;
  /** Session mode for gestures (07 §4.7); mirrors `session.set {mode}`. */
  readonly setMode: (mode: SessionMode) => Promise<void>;
  readonly mode: () => SessionMode;
  readonly dispose: () => void;
}

export interface EngineSyncOptions {
  readonly client: EngineClient;
  readonly store: StudioStore;
  readonly scheduler: FrameScheduler;
  readonly now?: () => number;
  /** Extra topics beyond {@link DEFAULT_TOPICS}. */
  readonly topics?: readonly SubSpec[];
  /** Detached windows with filtered subscriptions accept filtered rev jumps (01 §10.5). */
  readonly acceptFilteredJumps?: boolean;
}

/** One line for a `client.error` notification (`engine refused live.set /tracks/x/mixer/opacity: NotFound`). */
export function clientErrorText(msg: ClientErrorMsg): string {
  const e = msg.error;
  const variant =
    typeof e === 'object' && e !== null && typeof (e as { code?: unknown }).code === 'string'
      ? (e as { code: string }).code
      : 'error';
  const where = msg.path === undefined || msg.path === null ? msg.method : `${msg.method} ${msg.path}`;
  return `engine refused ${where}: ${variant}`;
}

export function connectEngineSync(opts: EngineSyncOptions): EngineSync {
  const { client, store, scheduler } = opts;
  const now = opts.now ?? (() => performance.now());
  const bus = new LiveBus(scheduler, now);
  let mode: SessionMode = 'edit';
  const gestures = new GestureController({
    transport: {
      request: (m, p) => client.request(m, p),
      notify: (m, p) => client.notify(m, p),
    },
    bus,
    scheduler,
    mode: () => mode,
    rttMs: () => client.clock.rttMs || 0,
    now,
  });
  const disposers: (() => void)[] = [];
  const overdueTimers = new Map<number, ReturnType<typeof setTimeout>>();

  // --- connection state
  const publishConn = (): void => {
    store.getState().setConnState(client.state, client.session);
  };
  publishConn();
  disposers.push(
    client.onState((s) => {
      publishConn();
      if (s.kind === 'reconnecting' || s.kind === 'idle' || s.kind === 'auth_required' || s.kind === 'incompatible') {
        gestures.onDisconnected();
      }
    }),
    client.onError((m) => {
      store.getState().setConnError(m);
    }),
  );

  // --- document
  let patchQueue: DocPatch[] = [];
  const flushPatches = (): void => {
    const msgs = patchQueue;
    patchQueue = [];
    if (msgs.length === 0) return;
    const outcome = store.getState().applyServerPatches(msgs, {
      me: client.session?.client_id ?? null,
      acceptFilteredJumps: opts.acceptFilteredJumps ?? false,
    });
    if (outcome.kind === 'gap') client.resync('gap');
    else if (outcome.kind === 'error') {
      store.getState().setConnError(`patch rejected: ${outcome.error.message}`);
      client.resync('gap');
    }
  };
  disposers.push(
    client.onSnapshot((e) => {
      // Patches queued before the snapshot are older than it or will be re-sent after it.
      patchQueue = patchQueue.filter((p) => p.rev > e.rev);
      store.getState().resetFromSnapshot(e.rev, e.doc);
    }),
  );

  // --- notifications
  disposers.push(
    client.onNotification((method, params) => {
      const st = store.getState();
      switch (method) {
        case 'doc.patch':
          if (isDocPatch(params)) {
            patchQueue.push(params);
            scheduler.schedule('sync', flushPatches);
          } else {
            st.setConnError('doc.patch: malformed params');
            client.resync('gap');
          }
          return;
        case 'diag':
          if (isDiagMsg(params)) st.setDiagnostics(params.epoch, params.rev, params.diagnostics);
          return;
        case 'history.changed':
          if (isHistoryChangedMsg(params)) st.setHistory(params);
          return;
        case 'engine.status':
          if (isEngineStatus(params)) st.setEngineStatus(params);
          return;
        case 'ctl.slots':
          if (isCtlSlotsMsg(params)) bus.setSlots(params);
          return;
        case 'live.state':
          if (isLiveStateMsg(params)) {
            bus.transport.onSnapshot(params.transport, client.clock, now());
            bus.setLiveSlots(params.epoch, params.live_slots);
          }
          return;
        case 'gesture.preempted':
          if (isGesturePreemptedMsg(params)) gestures.onPreempted(params.gesture, params.path, params.by);
          return;
        case 'client.error':
          // Failures of notification-style requests (`live.set` on an unknown path, …).
          st.setConnError(isClientErrorMsg(params) ? clientErrorText(params) : 'client.error: malformed params');
          return;
        default:
          return;
      }
    }),
  );

  // --- binary frames for main-thread consumers
  const onFrame = (f: StreamFrameMsg): void => {
    const bytes = new Uint8Array(f.buffer);
    let err: string | null = null;
    switch (f.kind) {
      case Lxb1Kind.values: {
        const r = bus.applyValues(bytes, f.offset, f.length);
        if (typeof r === 'string') err = r;
        break;
      }
      case Lxb1Kind.meters: {
        const r = bus.applyMeters(bytes, f.offset, f.length);
        if (typeof r === 'string') err = r;
        break;
      }
      case Lxb1Kind.audio:
        err = bus.applyAudio(bytes, f.offset, f.length);
        break;
      default:
        return;
    }
    if (err !== null) store.getState().setConnError(`stream ${f.streamId}: ${err}`);
  };
  disposers.push(client.onFrame(onFrame));

  // --- subscriptions
  for (const spec of [...DEFAULT_TOPICS, ...(opts.topics ?? [])]) disposers.push(client.subscribe(spec));

  // --- values stream on demand
  let valuesLease: StreamLease | null = null;
  disposers.push(
    bus.onDemand((n) => {
      if (n > 0 && valuesLease === null) {
        valuesLease = client.openStream({ kind: 'values', rate_hz: VALUES_STREAM_RATE_HZ });
      } else if (n === 0 && valuesLease !== null) {
        valuesLease.release();
        valuesLease = null;
      }
    }),
  );

  // --- edits
  const overdueMs = (): number => Math.max(2000, 10 * (client.clock.rttMs || 0));
  const submit = (edit: EditRequest): Promise<ApplyResult> => {
    const { seq, result } = client.apply({
      commands: [...edit.commands],
      label: edit.label,
      ...(edit.undo === undefined ? {} : { undo: edit.undo }),
      ...(edit.group === undefined ? {} : { group: edit.group }),
    });
    const st = store.getState();
    st.addPending({
      seq,
      sentAt: now(),
      label: edit.label,
      ...(edit.predict === undefined ? {} : { predict: edit.predict }),
      ...(edit.ghost === undefined ? {} : { ghost: edit.ghost }),
      status: 'sent',
      appliedRev: null,
    });
    overdueTimers.set(
      seq,
      setTimeout(() => {
        overdueTimers.delete(seq);
        store.getState().markOverdue(seq);
      }, overdueMs()),
    );
    const settle = (): void => {
      const t = overdueTimers.get(seq);
      if (t !== undefined) clearTimeout(t);
      overdueTimers.delete(seq);
    };
    return result.then(
      (r) => {
        settle();
        store.getState().markApplied(seq, r.rev);
        return r;
      },
      (err: unknown) => {
        settle();
        const e = err instanceof LuxRpcError ? err : LuxRpcError.client('ProtocolViolation', String(err));
        store.getState().failPending(seq, e, now());
        throw e;
      },
    );
  };

  const setMode = async (m: SessionMode): Promise<void> => {
    await client.request('session.set', { mode: m });
    mode = m;
  };

  return {
    bus,
    gestures,
    submit,
    setMode,
    mode: () => mode,
    dispose() {
      for (const d of disposers.splice(0)) d();
      valuesLease?.release();
      valuesLease = null;
      for (const t of overdueTimers.values()) clearTimeout(t);
      overdueTimers.clear();
    },
  };
}
