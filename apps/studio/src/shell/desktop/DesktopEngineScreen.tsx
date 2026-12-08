/**
 * The desktop shell's first screen until the session is live (instead of the
 * web build's connection screen, 07 §2.2): the managed engine starting, its
 * restarts and failures in plain words with Restart / safe mode / the engine
 * log, and "Connect to another engine" (the ordinary connection panel) for a
 * remote engine on the show network.
 *
 * Owner: desktop agent.
 */

import { type ReactElement, useState } from 'react';

import { Button, StatusChip } from '@/design';

import { ConnectionPanel } from '../connection/ConnectionPanel';
import { useServices } from '../services';
import * as ui from '../ui.css';
import * as css from './desktop.css';
import { type DesktopHost } from './desktopHost';
import { chipState, LOG_LINES, useSidecarStatus } from './EngineSidecarChip';
import { failureAdvice, statusLabel, statusSentence } from './statusText';

export function DesktopEngineScreen({ host }: { readonly host: DesktopHost }): ReactElement {
  const services = useServices();
  const status = useSidecarStatus(host);
  const [remote, setRemote] = useState(false);
  const [log, setLog] = useState<string | null>(null);

  const run = (what: string, p: Promise<void>): void => {
    p.catch((err: unknown) => {
      services.toasts.push({
        severity: 'error',
        message: `${what} failed: ${err instanceof Error ? err.message : 'the desktop shell did not answer'}.`,
        key: `desktop.${what}`,
      });
    });
  };
  const stuck = status?.state === 'failed' || status?.state === 'stopped';

  return (
    <div className={css.screen} data-testid="desktop-engine-screen">
      <div className={`${ui.emptyCard} ${css.card}`}>
        <h2 className={ui.emptyTitle}>{stuck ? 'The engine is not running' : 'Starting LuxGraph'}</h2>
        {status !== null && (
          <div className={css.chipRow}>
            <StatusChip state={chipState(status)} label={statusLabel(status)} />
          </div>
        )}
        <p className={ui.emptyText} role="status">
          {status === null ? 'Asking the desktop shell about the engine.' : statusSentence(status)}
        </p>
        {status?.state === 'failed' && <p className={css.advice}>{failureAdvice(status.error.kind)}</p>}
        {stuck && (
          <div className={css.actions}>
            <Button
              onClick={() => {
                run('Start the engine', host.restart(false));
              }}
            >
              Start the engine
            </Button>
            <Button
              onClick={() => {
                run('Start in safe mode', host.restart(true));
              }}
            >
              Start in safe mode
            </Button>
            <Button
              aria-expanded={log !== null}
              onClick={() => {
                if (log !== null) {
                  setLog(null);
                  return;
                }
                host.logsTail(LOG_LINES).then(setLog, (err: unknown) => {
                  setLog(err instanceof Error ? err.message : 'The engine log could not be read.');
                });
              }}
            >
              {log === null ? 'Show engine log' : 'Hide engine log'}
            </Button>
          </div>
        )}
        {log !== null && (
          <pre className={css.log} aria-label="Engine log" tabIndex={0}>
            {log === '' ? 'The engine has not written anything yet.' : log}
          </pre>
        )}
        {remote ? (
          <ConnectionPanel />
        ) : (
          <div className={css.actions}>
            <Button
              size="compact"
              onClick={() => {
                setRemote(true);
              }}
            >
              Connect to another engine…
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}
