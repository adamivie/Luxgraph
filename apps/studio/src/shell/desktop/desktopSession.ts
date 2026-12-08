/**
 * Follows the desktop shell's engine (07 §2.2): whenever the shell attaches
 * to its engine (first start, restart, safe mode, re-attach), the window
 * connects to that endpoint (while the user works with a remote engine the
 * shell reports `external` instead, and the window is left alone). In the
 * launch smoke test (`LUX_STUDIO_SMOKE=1`) it reports to the shell each time
 * a session on a newly attached engine is live with its document loaded (the
 * restart scenario sees the engine replaced), or once that the engine failed.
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
      const smoke = host.smokeMode;
      let failed = false;
      /** Pid of the engine the shell is attached to (null while it is not). */
      let attachedPid: number | null = null;
      /** Pid whose live session was reported last. */
      let reportedPid: number | null = null;
      /** The session went down since the last report (a new report needs a new session). */
      let wentDown = true;

      const report = (ok: boolean, detail: string): void => {
        host.reportSmoke(ok, detail).catch((err: unknown) => {
          console.warn('smoke report failed', err instanceof Error ? err.message : err);
        });
      };
      const reportFailure = (detail: string): void => {
        if (!smoke || failed) return;
        failed = true;
        report(false, detail);
      };

      const onStatus = (s: SidecarStatus): void => {
        if (stopped) return;
        if (s.state === 'failed') {
          attachedPid = null;
          reportFailure(`engine failed: ${s.error.kind}: ${s.error.message}`);
          return;
        }
        // While the user works with a remote engine the shell reports `external`; `attached`
        // means the shell is (back) on its own engine, so the window follows it. Connecting
        // to the same address only nudges a waiting or reconnecting session.
        if (s.state !== 'attached') {
          attachedPid = null;
          return;
        }
        attachedPid = s.pid;
        localUrl = s.url;
        services.host.connect(s.url);
      };

      const offStatus = host.onStatus(onStatus);
      host.status().then(onStatus, (err: unknown) => {
        reportFailure(`engine status unavailable: ${err instanceof Error ? err.message : String(err)}`);
      });

      const offStore = !smoke
        ? () => undefined
        : services.store.subscribe((st) => {
            if (st.conn.state.kind !== 'live' || st.doc.rev === null) {
              wentDown = true;
              return;
            }
            if (failed || attachedPid === null || attachedPid === reportedPid || !wentDown) return;
            reportedPid = attachedPid;
            wentDown = false;
            report(true, `session live, document rev ${String(st.doc.rev)}`);
          });

      return () => {
        stopped = true;
        offStatus();
        offStore();
      };
    },
  };
}
