/**
 * Project lifecycle from the shell (07 §6.1 project menu, 01 §10.3
 * `project.*`, 06 §18–§19): new / open / save / save as / recover, with the
 * follow-ups each needs:
 *
 * - recent projects: the engine's `project.list_recent` (every project that
 *   engine opened, created or saved under a new name, by any client), then the
 *   ones this browser used on that engine that the engine no longer lists (a
 *   per-engine client-local list, keyed by the endpoint as paths are
 *   engine-side; 07 SC-07-2);
 * - `project.open`/`new` replies `recovery_available` → the recover dialog is
 *   offered (06 §19.4: the Studio asks before recovering); `read_only` (the
 *   project is locked by another engine, W0831) → a warning;
 * - `project.save` on a project without a location (an untitled document)
 *   goes to Save As instead of failing.
 *
 * The document itself is not touched here: the engine answers a replaced
 * document with `doc.reset {reason: "project_open"}` and the sync layer
 * re-snapshots (07 §4.4).
 */

import { isRecord, LuxRpcError, type ProjectOpened, type SaveReport } from '@/net';

import { type ShellServices } from '../services';
import { hostRequest, reportFailure } from './calls';
import { engine, errorMessage } from './requests';
import { parseStringList, PREF_KEYS } from '../prefs/prefs';

export const RECENT_LIMIT = 12;

/** True for an absolute engine-side path (POSIX `/…`, Windows `C:\…` / `C:/…` or UNC `\\…`). */
export function isAbsoluteEnginePath(path: string): boolean {
  return path.startsWith('/') || /^[A-Za-z]:[\\/]/.test(path) || path.startsWith('\\\\');
}

/** Validation message for a path typed by the user, or null when it is usable. */
export function enginePathProblem(path: string): string | null {
  const p = path.trim();
  if (p === '') return 'Enter a path on the engine machine.';
  if (p.startsWith('~')) return 'Use a full path: the engine does not expand “~”.';
  if (!isAbsoluteEnginePath(p)) return 'Use a full (absolute) path on the engine machine.';
  return null;
}

/** The engine endpoint the recent list belongs to. */
function recentKey(services: ShellServices): string {
  return services.host.getSnapshot().url ?? 'local';
}

export function localRecent(services: ShellServices): string[] {
  return services.prefs.get(PREF_KEYS.recentProjects(recentKey(services)), parseStringList, []);
}

/** Moves `path` to the front of the recent list. */
export function rememberProject(services: ShellServices, path: string): void {
  const list = [path, ...localRecent(services).filter((p) => p !== path)].slice(0, RECENT_LIMIT);
  services.prefs.set(PREF_KEYS.recentProjects(recentKey(services)), list);
}

/** One recent project: the engine knows its name, the local list only the path. */
export interface RecentEntry {
  readonly path: string;
  readonly name: string | null;
}

/** `project.list_recent` → `{items: [{path, name, opened_ms}]}` (`lux-api` `ProjectListRecentResult`). */
export function parseEngineRecent(v: unknown): RecentEntry[] | null {
  if (!isRecord(v) || !Array.isArray(v['items'])) return null;
  const out: RecentEntry[] = [];
  for (const it of v['items']) {
    if (isRecord(it) && typeof it['path'] === 'string' && typeof it['name'] === 'string')
      out.push({ path: it['path'], name: it['name'] });
  }
  return out;
}

/**
 * Recent projects, newest first: the engine's list, then this browser's
 * entries the engine does not list. An engine without `project.list_recent`
 * (`MethodNotFound`) gives the local list only; other failures propagate.
 */
export async function recentProjects(services: ShellServices): Promise<RecentEntry[]> {
  let remote: RecentEntry[] = [];
  try {
    const reply = await hostRequest(services.host)('project.list_recent', {});
    const parsed = parseEngineRecent(reply);
    if (parsed === null) {
      throw LuxRpcError.client('ProtocolViolation', 'project.list_recent: malformed result', 'project.list_recent');
    }
    remote = parsed;
  } catch (err) {
    if (!(err instanceof LuxRpcError && err.kind === 'MethodNotFound')) throw err;
  }
  const seen = new Set(remote.map((r) => r.path));
  const local = localRecent(services)
    .filter((p) => !seen.has(p))
    .map((path) => ({ path, name: null }));
  return [...remote, ...local].slice(0, RECENT_LIMIT);
}

/** Follow-ups of a successful `project.open` / `project.new`. */
function afterOpen(services: ShellServices, opened: ProjectOpened, verb: string): void {
  rememberProject(services, opened.path);
  const { toasts, ui } = services;
  toasts.push({ severity: 'ok', message: `${verb} “${opened.name}”.`, key: 'project.open' });
  if (opened.read_only) {
    toasts.push({
      severity: 'warn',
      message: 'The project is open read-only: another engine holds its lock. Use Save As to keep your changes.',
      key: 'project.read_only',
    });
  }
  const errors = opened.diagnostics.filter((d) => d.severity === 'Error').length;
  if (errors > 0) {
    toasts.push({
      severity: 'warn',
      message: `The project loaded with ${String(errors)} problem${errors === 1 ? '' : 's'}; see Diagnostics.`,
      key: 'project.diagnostics',
    });
  }
  if (opened.recovery_available) ui.getState().openDialog('project.recover');
}

export async function openProject(services: ShellServices, path: string): Promise<ProjectOpened> {
  const opened = await engine.projectOpen(hostRequest(services.host), path);
  afterOpen(services, opened, 'Opened');
  return opened;
}

export async function newProject(services: ShellServices, path: string, name: string): Promise<ProjectOpened> {
  const opened = await engine.projectNew(hostRequest(services.host), path, name);
  afterOpen(services, opened, 'Created');
  return opened;
}

export async function saveProjectAs(services: ShellServices, path: string): Promise<SaveReport> {
  const report = await engine.projectSaveAs(hostRequest(services.host), path);
  rememberProject(services, path);
  services.toasts.push({ severity: 'ok', message: `Saved to ${path}.`, key: 'project.saved' });
  return report;
}

/**
 * The engine's answers to `project.save` that mean "save somewhere else":
 * `Forbidden` naming the read-only project (`lux-engine::backend::save_error`)
 * and `InvalidParams` for a document without a location.
 */
function needsSaveAs(err: unknown): boolean {
  if (!(err instanceof LuxRpcError)) return false;
  if (err.kind === 'InvalidParams') {
    const detail = err.data?.['message'];
    return /project location/i.test(`${err.message} ${typeof detail === 'string' ? detail : ''}`);
  }
  if (err.kind === 'Forbidden') {
    const permission = err.data?.['permission'];
    return typeof permission === 'string' && /read-only|locked/i.test(permission);
  }
  return false;
}

/**
 * Save in place. A document without a location (nothing opened yet) or a
 * read-only one cannot be saved in place: Save As is offered instead.
 */
export async function saveProject(services: ShellServices): Promise<SaveReport | null> {
  const status = services.store.getState().status.engine;
  if (status !== null && (status.project === undefined || status.project === null)) {
    services.ui.getState().openDialog('project.saveAs');
    return null;
  }
  try {
    const report = await engine.projectSave(hostRequest(services.host));
    services.toasts.push({
      severity: 'ok',
      message: `Project saved (${String(report.files_written)} file${report.files_written === 1 ? '' : 's'} written).`,
      key: 'project.saved',
    });
    return report;
  } catch (err) {
    if (needsSaveAs(err)) {
      // Read-only (locked by another engine) or no location: the user picks a new place.
      services.toasts.push({ severity: 'warn', message: errorMessage(err, 'Save'), key: 'project.saved' });
      services.ui.getState().openDialog('project.saveAs');
      return null;
    }
    reportFailure(services.toasts, err, 'Save');
    return null;
  }
}
