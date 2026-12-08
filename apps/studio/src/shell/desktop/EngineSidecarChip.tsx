/**
 * Status-bar chip for the desktop engine (07 §2.2, §21.2): glowing state chip
 * (attached / starting / restarting n of 3 with countdown / stopped / failed /
 * remote) with glyph + text; its popover shows pid, project, "Restart",
 * "Restart in safe mode", "Show engine log" (tail in a mono well, copyable)
 * and, when failed, the failure reason with the log tail. Desktop only.
 *
 * Owner: desktop agent.
 */

import { type ReactElement, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import { Button, GlassPopover, type StateColor, StatusChip } from '@/design';

import { useServices } from '../services';
import * as css from './desktop.css';
import { type DesktopHost, type SidecarStatus } from './desktopHost';
import { failureAdvice, statusLabel, statusSentence } from './statusText';

/** Lines of engine log shown. */
export const LOG_LINES = 200;

export function chipState(s: SidecarStatus): StateColor {
  switch (s.state) {
    case 'attached':
      return s.safeMode ? 'warn' : 'ok';
    case 'probing':
    case 'spawning':
    case 'external':
      return 'info';
    case 'restarting':
    case 'stopped':
      return 'warn';
    case 'failed':
      return 'error';
  }
}

/** The shell's engine status, live (`null` until the first answer). */
export function useSidecarStatus(host: DesktopHost): SidecarStatus | null {
  const [status, setStatus] = useState<SidecarStatus | null>(null);
  useEffect(() => {
    let current = true;
    let seenEvent = false;
    const off = host.onStatus((s) => {
      seenEvent = true;
      setStatus(s);
    });
    host.status().then(
      (s) => {
        if (current && !seenEvent) setStatus(s);
      },
      () => undefined,
    );
    return () => {
      current = false;
      off();
    };
  }, [host]);
  return status;
}

/** Milliseconds left of a restart backoff, ticking (null when not restarting). */
function useCountdown(status: SidecarStatus | null): number | null {
  const [tick, setTick] = useState<{ readonly status: SidecarStatus; readonly remaining: number } | null>(null);
  useEffect(() => {
    if (status?.state !== 'restarting') return undefined;
    const deadline = performance.now() + status.inMs;
    const t = setInterval(() => {
      setTick({ status, remaining: Math.max(0, deadline - performance.now()) });
    }, 250);
    return () => {
      clearInterval(t);
    };
  }, [status]);
  if (status?.state !== 'restarting') return null;
  return tick?.status === status ? tick.remaining : status.inMs;
}

export function EngineSidecarChip({ host }: { readonly host: DesktopHost }): ReactElement {
  const services = useServices();
  const status = useSidecarStatus(host);
  const remaining = useCountdown(status);
  const anchor = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);
  const [log, setLog] = useState<string | null>(null);
  const [logError, setLogError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  const failed = status?.state === 'failed';
  const loadLog = useCallback((): void => {
    setLogError(null);
    host.logsTail(LOG_LINES).then(
      (text) => {
        setLog(text);
      },
      (err: unknown) => {
        setLogError(err instanceof Error ? err.message : 'The engine log could not be read.');
      },
    );
  }, [host]);

  // A failure opens with its log (the reason is usually in the last lines), once per opening.
  const autoLoaded = useRef(false);
  useEffect(() => {
    if (!open) {
      autoLoaded.current = false;
      return;
    }
    if (failed && !autoLoaded.current) {
      autoLoaded.current = true;
      loadLog();
    }
  }, [open, failed, loadLog]);

  // The popover is placed when it opens; when its content grows (the log well, a failure),
  // the window `resize` it listens to places it again so it stays on screen.
  useLayoutEffect(() => {
    if (open) window.dispatchEvent(new Event('resize'));
  }, [open, log, logError, status]);

  const run = (what: string, p: Promise<void>): void => {
    p.catch((err: unknown) => {
      services.toasts.push({
        severity: 'error',
        message: `${what} failed: ${err instanceof Error ? err.message : 'the desktop shell did not answer'}.`,
        key: `desktop.${what}`,
      });
    });
  };

  const label = status === null ? 'Engine' : statusLabel(status, remaining ?? undefined);
  const state: StateColor = status === null ? 'info' : chipState(status);

  return (
    <>
      <span ref={anchor} data-testid="engine-sidecar-chip" data-sidecar-state={status?.state ?? 'unknown'}>
        <StatusChip
          state={state}
          lit={status?.state === 'attached'}
          label={label}
          onClick={() => {
            setOpen((o) => !o);
          }}
        />
      </span>
      <GlassPopover
        open={open}
        onClose={() => {
          setOpen(false);
          setCopied(false);
        }}
        anchorRef={anchor}
        label="Engine"
        side="top"
        align="end"
      >
        <div className={css.popover}>
          <p className={css.sentence} role="status">
            {status === null ? 'Asking the desktop shell about the engine.' : statusSentence(status)}
          </p>
          {status?.state === 'failed' && <p className={css.advice}>{failureAdvice(status.error.kind)}</p>}
          {status?.state === 'attached' && (
            <dl className={css.facts}>
              <dt className={css.factTerm}>Process</dt>
              <dd className={css.factValue}>{String(status.pid)}</dd>
              <dt className={css.factTerm}>Project</dt>
              <dd className={css.factValue} title={status.project ?? undefined}>
                {status.project ?? 'none'}
              </dd>
              <dt className={css.factTerm}>Address</dt>
              <dd className={css.factValue} data-testid="engine-address">
                {status.url}
              </dd>
              {status.safeMode && (
                <>
                  <dt className={css.factTerm}>Mode</dt>
                  <dd className={css.factValue}>Safe mode: graphs are not running</dd>
                </>
              )}
            </dl>
          )}
          {status?.state === 'external' && (
            <dl className={css.facts}>
              <dt className={css.factTerm}>Address</dt>
              <dd className={css.factValue}>{status.url}</dd>
            </dl>
          )}
          <div className={css.actions}>
            {status?.state === 'external' ? (
              <Button
                size="compact"
                onClick={() => {
                  run('Switching to this computer’s engine', host.connectRemote(''));
                }}
              >
                Use this computer’s engine
              </Button>
            ) : (
              <>
                <Button
                  size="compact"
                  onClick={() => {
                    run('Restart', host.restart(false));
                  }}
                >
                  Restart
                </Button>
                <Button
                  size="compact"
                  onClick={() => {
                    run('Restart in safe mode', host.restart(true));
                  }}
                >
                  Restart in safe mode
                </Button>
              </>
            )}
            <Button
              size="compact"
              aria-expanded={log !== null}
              onClick={() => {
                if (log === null) loadLog();
                else setLog(null);
              }}
            >
              {log === null ? 'Show engine log' : 'Hide engine log'}
            </Button>
          </div>
          {logError !== null && (
            <p className={css.sentence} role="alert">
              {logError}
            </p>
          )}
          {log !== null && (
            <>
              <div className={css.logHeader}>
                <span className={css.grow}>Last {String(LOG_LINES)} lines</span>
                <Button size="compact" onClick={loadLog}>
                  Refresh
                </Button>
                <Button
                  size="compact"
                  onClick={() => {
                    navigator.clipboard.writeText(log).then(
                      () => {
                        setCopied(true);
                      },
                      () => {
                        setCopied(false);
                      },
                    );
                  }}
                >
                  {copied ? 'Copied' : 'Copy'}
                </Button>
              </div>
              <pre className={css.log} aria-label="Engine log" tabIndex={0}>
                {log === '' ? 'The engine has not written anything yet.' : log}
              </pre>
            </>
          )}
        </div>
      </GlassPopover>
    </>
  );
}
