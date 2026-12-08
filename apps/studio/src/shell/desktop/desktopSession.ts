/**
 * Follows the desktop shell's engine (07 §2.2): whenever the shell attaches
 * to its engine (first start, restart, safe mode, re-attach), the window
 * connects to that endpoint (while the user works with a remote engine the
 * shell reports `external` instead, and the window is left alone). In the
 * launch smoke test (`LUX_STUDIO_SMOKE=1`) it reports to the shell once the
 * session is live and the document loaded, or the engine failed.
 *
 * Owner: desktop agent.
 */

import { type ShellServices } from '../services';
import { type DesktopHost, type SidecarStatus, type Unsubscribe } from './desktopHost';

export interface DesktopSession {
  /** The shell's engine address (null until it attached once). */
  readonly localUrl: () => string | null;
  /** Starts following the shell; returns the stop function. */
  readonly start: (services: ShellServices) => Unsubscribe;
}

export function createDesktopSession(host: DesktopHost): DesktopSession {
  let localUrl: string | null = null;

  return {
    localUrl: () => localUrl,
    start: (services) => {
      let stopped = false;
      let smokeDone = !host.smokeMode;

      const reportSmoke = (ok: boolean, detail: string): void => {
        if (smokeDone) return;
        smokeDone = true;
        host.reportSmoke(ok, detail).catch((err: unknown) => {
          console.warn('smoke report failed', err instanceof Error ? err.message : err);
        });
      };

      const onStatus = (s: SidecarStatus): void => {
        if (stopped) return;
        if (s.state === 'failed') {
          reportSmoke(false, `engine failed: ${s.error.kind}: ${s.error.message}`);
          return;
        }
        // While the user works with a remote engine the shell reports `external`; `attached`
        // means the shell is (back) on its own engine, so the window follows it. Connecting
        // to the same address only nudges a waiting or reconnecting session.
        if (s.state !== 'attached') return;
        localUrl = s.url;
        services.host.connect(s.url);
      };

      const offStatus = host.onStatus(onStatus);
      host.status().then(onStatus, (err: unknown) => {
        reportSmoke(false, `engine status unavailable: ${err instanceof Error ? err.message : String(err)}`);
      });

      const offStore = smokeDone
        ? () => undefined
        : services.store.subscribe((st) => {
            if (st.conn.state.kind !== 'live' || st.doc.rev === null) return;
            reportSmoke(true, `session live, document rev ${String(st.doc.rev)}`);
          });

      return () => {
        stopped = true;
        offStatus();
        offStore();
      };
    },
  };
}
