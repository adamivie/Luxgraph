/**
 * Narrowing of the shell's IPC payloads (untrusted JSON, snake_case) into the
 * `DesktopHost` types (camelCase). Every parser returns null on a shape it
 * does not know, so a newer shell never crashes an older webview.
 *
 * Owner: desktop agent.
 */

import { isRecord } from '@/net';
import {
  type DesktopEndpoint,
  type SidecarError,
  type SidecarErrorKind,
  type SidecarStatus,
  statusSentence,
} from '@/shell';

const ERROR_KINDS: ReadonlySet<string> = new Set<SidecarErrorKind>([
  'engine_missing',
  'spawn_failed',
  'start_timeout',
  'bind_failed',
  'project_locked',
  'project_unloadable',
  'crash_loop',
  'exited_early',
  'io',
]);

function isErrorKind(v: unknown): v is SidecarErrorKind {
  return typeof v === 'string' && ERROR_KINDS.has(v);
}

const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null);
const str = (v: unknown): string | null => (typeof v === 'string' ? v : null);
const bool = (v: unknown): boolean | null => (typeof v === 'boolean' ? v : null);

export function parseSidecarError(v: unknown): SidecarError | null {
  if (!isRecord(v) || !isErrorKind(v['kind'])) return null;
  const message = str(v['message']);
  return message === null ? null : { kind: v['kind'], message };
}

/** `lux_sidecar::StatusView` (`{state, …}`). */
export function parseStatus(v: unknown): SidecarStatus | null {
  if (!isRecord(v)) return null;
  switch (v['state']) {
    case 'probing':
      return { state: 'probing' };
    case 'spawning': {
      const attempt = num(v['attempt']);
      const safeMode = bool(v['safe_mode']);
      return attempt === null || safeMode === null ? null : { state: 'spawning', attempt, safeMode };
    }
    case 'attached': {
      const url = str(v['url']);
      const pid = num(v['pid']);
      const spawnedByUs = bool(v['spawned_by_us']);
      const safeMode = bool(v['safe_mode']);
      const project = v['project'] === null || v['project'] === undefined ? null : str(v['project']);
      if (url === null || pid === null || spawnedByUs === null || safeMode === null) return null;
      if (v['project'] !== null && v['project'] !== undefined && project === null) return null;
      return { state: 'attached', url, pid, spawnedByUs, project, safeMode };
    }
    case 'restarting': {
      const attempt = num(v['attempt']);
      const max = num(v['max']);
      const inMs = num(v['in_ms']);
      return attempt === null || max === null || inMs === null ? null : { state: 'restarting', attempt, max, inMs };
    }
    case 'stopped': {
      const code = v['code'] === null || v['code'] === undefined ? null : num(v['code']);
      if (v['code'] !== null && v['code'] !== undefined && code === null) return null;
      return { state: 'stopped', code };
    }
    case 'failed': {
      const error = parseSidecarError(v['error']);
      return error === null ? null : { state: 'failed', error };
    }
    case 'external': {
      const url = str(v['url']);
      return url === null ? null : { state: 'external', url };
    }
    default:
      return null;
  }
}

/** `sidecar://event` payload (`SidecarNotice {event, status}`); only the status is used. */
export function parseNoticeStatus(v: unknown): SidecarStatus | null {
  return isRecord(v) ? parseStatus(v['status']) : null;
}

/** `engine_endpoint` reply (`EndpointInfo`, already camelCase). */
export function parseEndpoint(v: unknown): DesktopEndpoint | null {
  if (!isRecord(v)) return null;
  const url = str(v['url']);
  const token = str(v['token']);
  const spawnedByUs = bool(v['spawnedByUs']);
  if (url === null || token === null || token === '' || spawnedByUs === null) return null;
  return { url, token, spawnedByUs };
}

/** `menu://command` payload. */
export function parseMenuCommand(v: unknown): string | null {
  if (!isRecord(v)) return null;
  const id = str(v['id']);
  return id === null || id === '' ? null : id;
}

/** `app://quit-requested` payload. */
export function parseQuitRequested(v: unknown): boolean | null {
  return isRecord(v) ? bool(v['spawnedByUs']) : null;
}

/** A rejected `invoke`: the shell's error value (a string, `{kind, message}`, `{reason, message}` or a status). */
export function describeShellError(v: unknown): { readonly kind: string; readonly message: string } {
  if (typeof v === 'string') return { kind: 'shell', message: v };
  if (v instanceof Error) return { kind: 'shell', message: v.message };
  if (isRecord(v)) {
    const message = str(v['message']);
    const kind = str(v['kind']) ?? str(v['reason']);
    if (message !== null) return { kind: kind ?? 'shell', message };
    const status = parseStatus(v);
    if (status !== null) return { kind: `not_attached:${status.state}`, message: statusSentence(status) };
  }
  return { kind: 'shell', message: 'The desktop shell reported an error.' };
}
