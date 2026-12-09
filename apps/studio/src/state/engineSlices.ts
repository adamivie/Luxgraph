/**
 * Engine-mirrored store slices (07 §4.3): `conn`, `doc`, `diag`, `history`,
 * `status`. They are written only by the sync layer (`sync.ts`) from engine
 * messages; views read them with selectors.
 */

import { type StateCreator } from 'zustand/vanilla';

import {
  type ConnState,
  type Diagnostic,
  type DocPatch,
  type DocRev,
  type EngineStatus,
  type HelloResult,
  type HistoryChangedMsg,
  type LuxRpcError,
  type ReconnectReport,
} from '@/net';

import {
  addPending,
  applyPatchMessages,
  type ApplyOptions,
  dismissError,
  type DocState,
  failPending,
  initialDocState,
  markApplied,
  markOverdue,
  type PatchOutcome,
  type PendingOp,
  removePending,
  resetFromSnapshot,
} from './doc';

export interface ConnSlice {
  readonly conn: {
    readonly state: ConnState;
    /** Session from the last successful hello: role, permissions, features, limits, server. */
    readonly session: HelloResult | null;
    /** Last non-fatal protocol/transport problem (for the diagnostics panel). */
    readonly lastError: string | null;
    /** How the last reconnect ended: resumed or re-synchronized (07 §4.4, connection panel). */
    readonly lastReconnect: ReconnectReport | null;
  };
  readonly setConnState: (state: ConnState, session: HelloResult | null) => void;
  readonly setLastReconnect: (r: ReconnectReport) => void;
  readonly setConnError: (message: string | null) => void;
}

export interface DocSlice {
  readonly doc: DocState;
  /**
   * Bumped whenever the engine replaces the document with another one (`doc.reset` for a
   * project open, new or recover, from any client; not a `lag` resync of the same document).
   * Per-document UI state (canvas selection, pins) follows it (C1 verification §6.9).
   */
  readonly docGeneration: number;
  /** A `doc.reset` arrived with `reason`. */
  readonly noteDocReset: (reason: string) => void;
  /** Applies one frame's batch of patches in ONE commit (07 §4.4). */
  readonly applyServerPatches: (msgs: readonly DocPatch[], opts: ApplyOptions) => PatchOutcome;
  readonly resetFromSnapshot: (rev: DocRev, doc: unknown) => void;
  readonly addPending: (op: PendingOp) => void;
  readonly markApplied: (seq: number, rev: DocRev) => void;
  readonly confirmPending: (seq: number) => void;
  readonly failPending: (seq: number, error: LuxRpcError, at: number) => void;
  readonly markOverdue: (seq: number) => void;
  readonly dismissEditError: (seq: number) => void;
}

export interface DiagSlice {
  readonly diag: {
    readonly epoch: number;
    readonly rev: DocRev;
    readonly items: readonly Diagnostic[];
    /** Diagnostics by target DocPath (07 §4.3 "indexed by DocPath"). */
    readonly byTarget: ReadonlyMap<string, readonly Diagnostic[]>;
  };
  readonly setDiagnostics: (epoch: number, rev: DocRev, items: readonly Diagnostic[]) => void;
}

export interface HistorySlice {
  readonly history: {
    readonly canUndo: boolean;
    readonly canRedo: boolean;
    readonly topLabel: string | null;
  };
  readonly setHistory: (msg: HistoryChangedMsg) => void;
}

export interface StatusSlice {
  readonly status: { readonly engine: EngineStatus | null };
  readonly setEngineStatus: (s: EngineStatus) => void;
}

export type EngineSlices = ConnSlice & DocSlice & DiagSlice & HistorySlice & StatusSlice;

const EMPTY_TARGETS: ReadonlyMap<string, readonly Diagnostic[]> = new Map();

export const createEngineSlices: StateCreator<EngineSlices, [], [], EngineSlices> = (set, get) => ({
  conn: { state: { kind: 'idle' }, session: null, lastError: null, lastReconnect: null },
  setConnState(state, session) {
    set((s) => ({ conn: { ...s.conn, state, session } }));
  },
  setLastReconnect(r) {
    set((s) => ({ conn: { ...s.conn, lastReconnect: r } }));
  },
  setConnError(message) {
    set((s) => (s.conn.lastError === message ? s : { conn: { ...s.conn, lastError: message } }));
  },

  doc: initialDocState,
  docGeneration: 0,
  noteDocReset(reason) {
    if (reason !== 'lag') set((s) => ({ docGeneration: s.docGeneration + 1 }));
  },
  applyServerPatches(msgs, opts) {
    const { state, outcome } = applyPatchMessages(get().doc, msgs, opts);
    if (state !== get().doc) set({ doc: state });
    return outcome;
  },
  resetFromSnapshot(rev, doc) {
    set((s) => ({ doc: resetFromSnapshot(s.doc, rev, doc) }));
  },
  addPending(op) {
    set((s) => ({ doc: addPending(s.doc, op) }));
  },
  markApplied(seq, rev) {
    set((s) => {
      const doc = markApplied(s.doc, seq, rev);
      return doc === s.doc ? s : { doc };
    });
  },
  confirmPending(seq) {
    set((s) => {
      const doc = removePending(s.doc, seq);
      return doc === s.doc ? s : { doc };
    });
  },
  failPending(seq, error, at) {
    set((s) => {
      const doc = failPending(s.doc, seq, error, at);
      return doc === s.doc ? s : { doc };
    });
  },
  markOverdue(seq) {
    set((s) => {
      const doc = markOverdue(s.doc, seq);
      return doc === s.doc ? s : { doc };
    });
  },
  dismissEditError(seq) {
    set((s) => ({ doc: dismissError(s.doc, seq) }));
  },

  diag: { epoch: 0, rev: 0, items: [], byTarget: EMPTY_TARGETS },
  setDiagnostics(epoch, rev, items) {
    const byTarget = new Map<string, Diagnostic[]>();
    for (const d of items) {
      for (const t of [d.target, ...(d.related ?? [])]) {
        if (t === undefined || t === null) continue;
        const list = byTarget.get(t);
        if (list === undefined) byTarget.set(t, [d]);
        else list.push(d);
      }
    }
    set({ diag: { epoch, rev, items, byTarget } });
  },

  history: { canUndo: false, canRedo: false, topLabel: null },
  setHistory(msg) {
    set({ history: { canUndo: msg.can_undo, canRedo: msg.can_redo, topLabel: msg.top_label ?? null } });
  },

  status: { engine: null },
  setEngineStatus(engine) {
    set({ status: { engine } });
  },
});
