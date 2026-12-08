/**
 * "Export points CSV…" (07 §9.7, 03 §20 `csv_points`, M1c-A2 W10): asks the
 * engine for every pixel's position and address (`stage.export_points`) and
 * saves it as `<project>-points.csv` (name, node, x, y, z, strand,
 * controller, port, universe, channel). Failures are toasts.
 *
 * Owner: stage agent.
 */

import { type StageExportPointsResult } from '@/model';
import { reportFailure, type ShellServices } from '@/shell';

/** File name for a project ("First Light" → "First-Light-points.csv"). */
export function pointsFileName(project: string | null): string {
  const safe = (project ?? '').replace(/[^\p{L}\p{N}._-]+/gu, '-').replace(/^-+|-+$/g, '');
  return `${safe === '' ? 'stage' : safe}-points.csv`;
}

function isResult(v: unknown): v is StageExportPointsResult {
  return typeof v === 'object' && v !== null && typeof (v as { csv?: unknown }).csv === 'string';
}

/** Fetches the CSV and saves it. Resolves to the file name, or null after a failure (reported). */
export async function exportPointsCsv(services: ShellServices): Promise<string | null> {
  const label = 'Export points CSV';
  const client = services.host.connection?.client;
  if (client === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'edit:offline' });
    return null;
  }
  try {
    const res = await client.request('stage.export_points', {});
    if (!isResult(res)) throw new Error('the engine sent no CSV');
    const s = services.store.getState();
    const file = pointsFileName(s.status.engine?.project ?? null);
    const url = URL.createObjectURL(new Blob([res.csv], { type: 'text/csv;charset=utf-8' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = file;
    a.rel = 'noopener';
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => {
      URL.revokeObjectURL(url);
    }, 0);
    const rows = Math.max(0, res.csv.split('\n').filter((l) => l.trim() !== '').length - 1);
    services.toasts.push({ severity: 'info', message: `Saved ${file} (${String(rows)} points).`, key: 'points-csv' });
    return file;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return null;
  }
}
