/**
 * "Download document snapshot" (M1c-A2 W1, 07 §27.6 test 1): saves the
 * Studio's **mirror** of the document — the server state it has applied, not
 * the view with pending predictions — as `luxgraph-doc-rev<rev>.json`
 * (`{rev, doc}`). Support uses it to compare a Studio against the engine's
 * `doc.snapshot`; it is unavailable while edits are still in flight, because
 * the mirror is then about to change.
 */

import { type StudioState } from '@/state';

export type SnapshotReadiness =
  { readonly ok: true; readonly rev: number; readonly doc: unknown } | { readonly ok: false; readonly reason: string };

/** Pure: whether the mirror can be saved now, and what to save. */
export function snapshotReadiness(s: StudioState): SnapshotReadiness {
  if (s.doc.rev === null) return { ok: false, reason: 'No document is loaded yet.' };
  const pending = s.doc.pending.length;
  if (pending > 0)
    return {
      ok: false,
      reason: `${String(pending)} ${pending === 1 ? 'edit is' : 'edits are'} still on the way to the engine; try again in a moment.`,
    };
  return { ok: true, rev: s.doc.rev, doc: s.doc.mirror };
}

export function snapshotFileName(rev: number): string {
  return `luxgraph-doc-rev${String(rev)}.json`;
}

/** The file body: `{rev, doc}`, pretty-printed for reading. */
export function snapshotJson(rev: number, doc: unknown): string {
  return `${JSON.stringify({ rev, doc }, null, 2)}\n`;
}

/** Saves the snapshot through a download link. Returns the file name, or the reason it is unavailable. */
export function downloadSnapshot(s: StudioState): { readonly file: string } | { readonly reason: string } {
  const r = snapshotReadiness(s);
  if (!r.ok) return { reason: r.reason };
  const file = snapshotFileName(r.rev);
  const url = URL.createObjectURL(new Blob([snapshotJson(r.rev, r.doc)], { type: 'application/json' }));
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
  return { file };
}
