/**
 * Installer sheet (09 C.4): what the person on the ladder needs per port and
 * run (prop, string, pixels, start/end address, IC, colour order, null
 * pixels, fuse and notes), as a table, a CSV download and a print-ready page
 * (only the sheet prints, black on white).
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

import { Button } from '@/design';
import { INSTALLER_COLUMNS, installerCsv, type InstallerRow, installerRows, orderedControllers } from '@/model';

import { useStageDoc } from '../stage/stageContext';
import * as css from './output.css';
import { usePatchData } from './usePatchData';

export interface InstallerSheetProps {
  readonly controller?: string;
}

/** File name of a controller's sheet ("Roofline-sACN-installer.csv"). */
export function installerFileName(name: string): string {
  const safe = name.replace(/[^\p{L}\p{N}._-]+/gu, '-').replace(/^-+|-+$/g, '');
  return `${safe === '' ? 'controller' : safe}-installer.csv`;
}

function download(name: string, text: string): void {
  const url = URL.createObjectURL(new Blob([text], { type: 'text/csv;charset=utf-8' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.rel = 'noopener';
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 0);
}

/** Prints only the installer sheet (`body[data-lux-print]` print CSS). */
export function printInstallerSheet(): void {
  const body = document.body;
  body.dataset['luxPrint'] = 'installer';
  const done = (): void => {
    delete body.dataset['luxPrint'];
    window.removeEventListener('afterprint', done);
  };
  window.addEventListener('afterprint', done);
  window.print();
}

function Sheet({ name, rows }: { readonly name: string; readonly rows: readonly InstallerRow[] }) {
  return (
    <section aria-label={`${name} installer sheet`}>
      <div className={css.panelHeader}>
        <h3 className={css.sheetTitle}>{name}</h3>
        <span className={css.spacer} />
        <Button
          size="compact"
          data-print="hide"
          disabled={rows.length === 0}
          aria-label={`Download CSV for ${name}`}
          onClick={() => {
            download(installerFileName(name), installerCsv(rows));
          }}
        >
          Download CSV
        </Button>
      </div>
      {rows.length === 0 ? (
        <p className={css.muted}>Nothing is patched to this controller yet.</p>
      ) : (
        <table className={css.sheetTable} aria-label={`${name} runs`}>
          <thead>
            <tr>
              {INSTALLER_COLUMNS.map((c) => (
                <th key={c.key} className={css.th} scope="col">
                  {c.label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={`${String(r.port)}-${String(r.run)}`} className={css.tr}>
                {INSTALLER_COLUMNS.map((c) => (
                  <td
                    key={c.key}
                    className={c.key === 'prop' || c.key === 'notes' ? css.td : `${css.td} ${css.monoCell}`}
                  >
                    {r[c.key] ?? '—'}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
  );
}

export function InstallerSheet({ controller }: InstallerSheetProps): ReactNode {
  const doc = useStageDoc();
  const data = usePatchData();
  if (data.summary === null)
    return <p className={css.hint}>The installer sheet appears when the engine answers patch.summary.</p>;
  const ids = controller === undefined ? orderedControllers(doc).map((c) => c.id) : [controller];
  const sheets = ids.flatMap((id) => {
    const c = doc.controllers[id];
    const s = data.summary?.controllers.find((x) => x.controller === id);
    return c === undefined || s === undefined ? [] : [{ id, name: c.name, rows: installerRows(doc, id, s) }];
  });
  return (
    <div className={`${css.body} ${css.printSheet}`}>
      <div className={css.fixRow} data-print="hide">
        <Button size="compact" onClick={printInstallerSheet}>
          Print
        </Button>
        <span className={css.muted}>Prints only the sheet, black on white.</span>
      </div>
      {sheets.length === 0 ? (
        <p className={css.muted}>No controller to list.</p>
      ) : (
        sheets.map((s) => <Sheet key={s.id} name={s.name} rows={s.rows} />)
      )}
    </div>
  );
}
