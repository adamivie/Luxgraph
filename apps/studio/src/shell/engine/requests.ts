/**
 * Typed wrappers for the engine requests the shell issues (01 §10.3), result
 * guards, and user-facing messages for errors (07 §21.2).
 */

import {
  type HistoryItem,
  type HistoryJumpParams,
  type HistoryListParams,
  isHistoryList,
  isProjectOpened,
  isProjectRecovered,
  isRecord,
  isSaveReport,
  isUndoResult,
  LuxRpcError,
  type OnOffParams,
  type ProjectNewParams,
  type ProjectOpened,
  type ProjectOpenParams,
  type ProjectRecovered,
  type ProjectRecoverParams,
  type ProjectSaveAsParams,
  type ProjectSaveParams,
  type RecoveryChoice,
  type SaveReport,
  type UndoParams,
  type UndoResult,
} from '@/net';

/** The request function of an `EngineClient` (tests pass fakes). */
export type RequestFn = (method: string, params: unknown) => Promise<unknown>;

/**
 * Narrows a result with its generated-type guard; a reply of another shape is
 * a protocol violation (the engine and the Studio disagree on the schema).
 */
function expectShape<T>(method: string, v: unknown, guard: (v: unknown) => v is T): T {
  if (guard(v)) return v;
  throw LuxRpcError.client('ProtocolViolation', `${method}: the engine reply does not match the protocol`, method);
}

/** `method` → params for the calls below (the generated param types, 01 §10.3). */
interface MethodParams {
  readonly undo: UndoParams;
  readonly redo: Record<string, never>;
  readonly 'history.list': HistoryListParams;
  readonly 'history.jump': HistoryJumpParams;
  readonly 'project.new': ProjectNewParams;
  readonly 'project.open': ProjectOpenParams;
  readonly 'project.save': ProjectSaveParams;
  readonly 'project.save_as': ProjectSaveAsParams;
  readonly 'project.recover': ProjectRecoverParams;
  readonly 'output.blackout': OnOffParams;
}

function call<M extends keyof MethodParams>(req: RequestFn, method: M, params: MethodParams[M]): Promise<unknown> {
  return req(method, params);
}

const isEmptyObject = (v: unknown): v is Record<string, never> => isRecord(v);

// ------------------------------------------------------------------ history

export type HistoryEntry = HistoryItem;

export const engine = {
  undo: async (req: RequestFn): Promise<UndoResult> =>
    expectShape('undo', await call(req, 'undo', { scope: 'global' }), isUndoResult),
  redo: async (req: RequestFn): Promise<UndoResult> => expectShape('redo', await call(req, 'redo', {}), isUndoResult),
  historyList: async (req: RequestFn, limit = 100): Promise<HistoryItem[]> =>
    expectShape('history.list', await call(req, 'history.list', { limit }), isHistoryList),
  historyJump: (req: RequestFn, entry: number) => call(req, 'history.jump', { entry }),

  projectNew: async (req: RequestFn, path: string, name: string): Promise<ProjectOpened> =>
    expectShape('project.new', await call(req, 'project.new', { path, name }), isProjectOpened),
  projectOpen: async (req: RequestFn, path: string): Promise<ProjectOpened> =>
    expectShape('project.open', await call(req, 'project.open', { path, opts: {} }), isProjectOpened),
  projectSave: async (req: RequestFn): Promise<SaveReport> =>
    expectShape('project.save', await call(req, 'project.save', {}), isSaveReport),
  projectSaveAs: async (req: RequestFn, path: string): Promise<SaveReport> =>
    expectShape('project.save_as', await call(req, 'project.save_as', { path }), isSaveReport),
  /**
   * `project.recover`: `recover` / `keep_both` replay the autosave (a replay
   * report), `open_saved` discards it (`{}`, then `null` here).
   */
  projectRecover: async (req: RequestFn, choice: RecoveryChoice): Promise<ProjectRecovered | null> => {
    const r = await call(req, 'project.recover', { choice });
    if (isProjectRecovered(r)) return r;
    expectShape('project.recover', r, isEmptyObject);
    return null;
  },

  transportPlay: (req: RequestFn) => req('transport.play', {}),
  transportStop: (req: RequestFn) => req('transport.stop', {}),
  transportBpm: (req: RequestFn, bpm: number) => req('transport.bpm', { bpm }),
  transportTap: (req: RequestFn) => req('transport.tap', {}),

  arm: (req: RequestFn) => req('output.arm', {}),
  disarm: (req: RequestFn) => req('output.disarm', {}),
  blackout: (req: RequestFn, on: boolean) => call(req, 'output.blackout', { on }),
  panic: (req: RequestFn) => req('panic', {}),
} as const;

// ------------------------------------------------------------------ project

export const RECOVERY_CHOICES = ['recover', 'open_saved', 'keep_both'] as const satisfies readonly RecoveryChoice[];
export type { RecoveryChoice, SaveReport };

// ------------------------------------------------------------------ devices (04 §12.2)

export type DeviceHealthState = 'Disabled' | 'Unknown' | 'Online' | 'Degraded' | 'Offline' | 'Stale' | 'SendOnly';

const HEALTH_STATES: readonly DeviceHealthState[] = [
  'Disabled',
  'Unknown',
  'Online',
  'Degraded',
  'Offline',
  'Stale',
  'SendOnly',
];

export interface DeviceHealth {
  readonly device: string;
  readonly state: DeviceHealthState;
  readonly reasons: readonly string[];
  readonly fps: number | null;
  readonly rttMs: number | null;
}

function parseHealth(v: unknown): DeviceHealth | null {
  if (!isRecord(v) || typeof v['device'] !== 'string') return null;
  const state = v['state'];
  if (typeof state !== 'string' || !(HEALTH_STATES as readonly string[]).includes(state)) return null;
  const reasons = Array.isArray(v['reasons'])
    ? v['reasons']
        .map((r) => (typeof r === 'string' ? r : isRecord(r) ? (Object.keys(r)[0] ?? '') : ''))
        .filter(Boolean)
    : [];
  return {
    device: v['device'],
    state: state as DeviceHealthState,
    reasons,
    fps: typeof v['fps'] === 'number' ? v['fps'] : null,
    rttMs: typeof v['rtt_ms'] === 'number' ? v['rtt_ms'] : null,
  };
}

/**
 * `devices` topic payloads (01 §10.4, 04 §13.1 `DeviceEvent`): a `Health`
 * event, a list of them, or a `{ devices: DeviceHealth[] }` summary. Returns
 * the health records it carries (other events are ignored here).
 */
export function parseDeviceHealth(v: unknown): DeviceHealth[] {
  const inner: unknown = isRecord(v) ? v['devices'] : undefined;
  const events: readonly unknown[] = Array.isArray(v)
    ? (v as unknown[])
    : Array.isArray(inner)
      ? (inner as unknown[])
      : [v];
  const out: DeviceHealth[] = [];
  for (const e of events) {
    const inner = isRecord(e) && 'Health' in e ? e['Health'] : e;
    const h = parseHealth(inner);
    if (h !== null) out.push(h);
  }
  return out;
}

// ------------------------------------------------------------------ errors

/** A user-facing message for a failed request (07 §21.2: mapped messages with the code). */
export function errorMessage(err: unknown, action: string): string {
  if (err instanceof LuxRpcError) {
    const kind = err.kind;
    if (kind === 'NotConnected' || kind === 'Disconnected') return `${action}: not connected to the engine.`;
    if (kind === 'Timeout') return `${action}: the engine did not answer in time.`;
    if (kind === 'Forbidden') return `${action}: your role does not allow this.`;
    if (kind === 'ShowLocked') return `${action}: the show is locked.`;
    if (kind === 'MethodNotFound') return `${action}: this engine does not support it yet.`;
    if (kind === 'Internal') {
      const incident = err.data?.['incident'];
      return `${action} failed inside the engine${typeof incident === 'string' ? ` (incident ${incident})` : ''}.`;
    }
    return `${action} failed: ${err.message} (${kind}).`;
  }
  return `${action} failed: ${err instanceof Error ? err.message : String(err)}`;
}
