/**
 * Waiting for the document mirror to show an edit (verification fix, M1c B2).
 *
 * `sync.submit` resolves when the engine accepts an envelope; the patch that
 * carries the change can arrive a moment later. Navigation that depends on the
 * new entity (open the graph just created, focus the clip instance on a track
 * just added) waits for it here, otherwise the editor sees a target that does
 * not exist yet and falls back to another graph.
 *
 * Owner: verification (B2).
 */

import { type ShellServices } from '@/shell';

/** Default wait before giving up (the engine answers far sooner; offline mirrors never will). */
export const DOC_WAIT_MS = 5000;

/**
 * Resolves true once `ready(view)` holds for the document view (immediately
 * when it already does), false after `timeoutMs`.
 */
export function whenDoc(
  services: ShellServices,
  ready: (view: unknown) => boolean,
  timeoutMs = DOC_WAIT_MS,
): Promise<boolean> {
  if (ready(services.store.getState().doc.view)) return Promise.resolve(true);
  return new Promise((resolve) => {
    const done = (ok: boolean): void => {
      clearTimeout(timer);
      off();
      resolve(ok);
    };
    const off = services.store.subscribe((s) => {
      if (ready(s.doc.view)) done(true);
    });
    const timer = setTimeout(() => {
      done(false);
    }, timeoutMs);
  });
}

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

/** The view holds document graph `id`. */
export const hasGraph =
  (id: string) =>
  (view: unknown): boolean =>
    rec(rec(rec(view)?.['graphs'])?.[id]) !== null;

/** The view holds mixer track `id`. */
export const hasTrack =
  (id: string) =>
  (view: unknown): boolean =>
    rec(rec(rec(rec(view)?.['mixer'])?.['tracks'])?.[id]) !== null;
