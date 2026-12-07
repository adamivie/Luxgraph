/**
 * Typed wrappers for the engine requests the shell issues (01 §10.3), result
 * guards, and user-facing messages for errors (07 §21.2).
 */

import { isRecord, LuxRpcError } from '@/net';

/** The request function of an `EngineClient` (tests pass fakes). */
export type RequestFn = (method: string, params: unknown) => Promise<unknown>;

// ------------------------------------------------------------------ history

export interface HistoryOrigin {
  readonly client: number;
  readonly kind: string;
  readonly user?: string;
}

export interface HistoryEntry {
  readonly id: number;
  readonly label: string;
  readonly origin: HistoryOrigin;
  readonly atMs: number;
  /** True when the entry is on the redo stack. */
  readonly redo: boolean;
}

function parseOrigin(v: unknown): HistoryOrigin {
  if (!isRecord(v)) return { client: -1, kind: 'unknown' };
  return {
    client: typeof v['client'] === 'number' ? v['client'] : -1,
    kind: typeof v['kind'] === 'string' ? v['kind'] : 'unknown',
    ...(typeof v['user'] === 'string' ? { user: v['user'] } : {}),
  };
}

/** `history.list` result (`HistoryItem[]`, 01 §6.5); malformed items are dropped. */
export function parseHistory(v: unknown): HistoryEntry[] {
  const items = Array.isArray(v) ? v : isRecord(v) && Array.isArray(v['items']) ? v['items'] : [];
  const out: HistoryEntry[] = [];
  for (const it of items) {
    if (!isRecord(it) || typeof it['id'] !== 'number' || typeof it['label'] !== 'string') continue;
    out.push({
      id: it['id'],
      label: it['label'],
      origin: parseOrigin(it['origin']),
      atMs: typeof it['at_ms'] === 'number' ? it['at_ms'] : 0,
      redo: it['redo'] === true,
    });
  }
  return out;
}

export const engine = {
  undo: (req: RequestFn) => req('undo', { scope: 'global' }),
  redo: (req: RequestFn) => req('redo', {}),
  historyList: async (req: RequestFn, limit = 100): Promise<HistoryEntry[]> =>
    parseHistory(await req('history.list', { limit })),
  historyJump: (req: RequestFn, entry: number) => req('history.jump', { entry }),

  projectNew: (req: RequestFn, path: string, name: string) => req('project.new', { path, name }),
  projectOpen: (req: RequestFn, path: string) => req('project.open', { path, opts: {} }),
  projectSave: async (req: RequestFn): Promise<SaveReport | null> => parseSaveReport(await req('project.save', {})),
  projectSaveAs: async (req: RequestFn, path: string): Promise<SaveReport | null> =>
    parseSaveReport(await req('project.save_as', { path })),
  projectRecover: (req: RequestFn, choice: RecoveryChoice) => req('project.recover', { choice }),
  projectListRecent: async (req: RequestFn): Promise<string[]> => parseRecent(await req('project.list_recent', {})),

  transportPlay: (req: RequestFn) => req('transport.play', {}),
  transportStop: (req: RequestFn) => req('transport.stop', {}),
  transportBpm: (req: RequestFn, bpm: number) => req('transport.bpm', { bpm }),
  transportTap: (req: RequestFn) => req('transport.tap', {}),

  arm: (req: RequestFn) => req('output.arm', {}),
  disarm: (req: RequestFn) => req('output.disarm', {}),
  blackout: (req: RequestFn, on: boolean) => req('output.blackout', { on }),
  panic: (req: RequestFn) => req('panic', {}),
} as const;

// ------------------------------------------------------------------ project

export const RECOVERY_CHOICES = ['recover', 'open_saved', 'keep_both'] as const;
export type RecoveryChoice = (typeof RECOVERY_CHOICES)[number];

export interface SaveReport {
  readonly rev: number;
  readonly filesWritten: number;
  readonly bytes: number;
}

export function parseSaveReport(v: unknown): SaveReport | null {
  if (!isRecord(v) || typeof v['rev'] !== 'number') return null;
  return {
    rev: v['rev'],
    filesWritten: typeof v['files_written'] === 'number' ? v['files_written'] : 0,
    bytes: typeof v['bytes'] === 'number' ? v['bytes'] : 0,
  };
}

/** `project.list_recent`: a list of paths, or of `{ path }` records. */
export function parseRecent(v: unknown): string[] {
  const items = Array.isArray(v) ? v : isRecord(v) && Array.isArray(v['items']) ? v['items'] : [];
  return items
    .map((it) => (typeof it === 'string' ? it : isRecord(it) && typeof it['path'] === 'string' ? it['path'] : null))
    .filter((p): p is string => p !== null);
}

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
