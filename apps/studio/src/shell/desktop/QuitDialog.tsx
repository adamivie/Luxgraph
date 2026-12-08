/**
 * Quit with the show running (07 §2.2): on `app://quit-requested` a glass
 * dialog says what is live (outputs armed, transport playing, from
 * `engine.status`) and offers "Quit Studio, keep show running" (default and
 * focused when armed or playing), "Stop engine and quit" (sends
 * `sys.shutdown`, then answers `stop_engine`; only offered when this shell
 * spawned the engine) and Cancel (Escape). Nothing armed or playing and a
 * spawned engine: stops it without asking (spec rule). An engine this shell
 * did not spawn is never stopped by quitting.
 *
 * Owner: desktop agent.
 */

import { type ReactElement, useEffect, useRef, useState } from 'react';

import { Button, STATE_GLYPHS } from '@/design';

import { Dialog } from '../dialogs/Dialog';
import { type ShellServices, useServices } from '../services';
import * as css from './desktop.css';
import { type DesktopHost, type QuitChoice } from './desktopHost';

/** How long "Stop engine and quit" waits for the engine to accept `sys.shutdown`. */
const SHUTDOWN_REQUEST_MS = 2000;

/** What is live on the engine this window is connected to (null: not connected, unknown). */
export interface LiveState {
  readonly armed: boolean;
  readonly playing: boolean;
}

/** What is live, when this window's session is with the engine at `localUrl`. */
export function liveStateOf(services: ShellServices, localUrl: string | null): LiveState | null {
  const c = services.host.connection;
  const s = services.store.getState();
  const k = s.conn.state.kind;
  if (c === null || localUrl === null || services.host.getSnapshot().url !== localUrl) return null;
  if (k !== 'live' && k !== 'syncing' && k !== 'resyncing') return null;
  return {
    armed: s.status.engine?.armed ?? false,
    playing: c.sync.bus.transport.known && c.sync.bus.transport.playing,
  };
}

/** Asks the engine to shut down cleanly (best effort: the shell terminates it after a grace period anyway). */
async function requestShutdown(services: ShellServices): Promise<void> {
  const c = services.host.connection;
  if (c === null) return;
  try {
    await c.client.request('sys.shutdown', {}, { timeoutMs: SHUTDOWN_REQUEST_MS });
  } catch {
    // Closing the socket can race the reply; the shell's grace period covers it.
  }
}

interface Pending {
  readonly spawnedByUs: boolean;
  readonly live: LiveState | null;
}

export function QuitDialog({ host }: { readonly host: DesktopHost }): ReactElement | null {
  const services = useServices();
  const [pending, setPending] = useState<Pending | null>(null);
  const [busy, setBusy] = useState(false);
  const keepRef = useRef<HTMLButtonElement>(null);
  const stopRef = useRef<HTMLButtonElement>(null);

  useEffect(
    () =>
      host.onQuitRequested((spawnedByUs) => {
        if (!spawnedByUs) {
          // Not ours: never stopped by quitting.
          void host.answerQuit('keep_engine');
          return;
        }
        void (async () => {
          const status = await host.status().catch(() => null);
          const live = liveStateOf(services, status?.state === 'attached' ? status.url : null);
          if (live !== null && !live.armed && !live.playing) {
            // Nothing live: stop the engine we started, without asking.
            await requestShutdown(services);
            await host.answerQuit('stop_engine');
            return;
          }
          await host.answerQuit('asking');
          setBusy(false);
          setPending({ spawnedByUs, live });
        })().catch((err: unknown) => {
          console.warn('quit: the desktop shell did not take the answer', err instanceof Error ? err.message : err);
        });
      }),
    [host, services],
  );

  if (pending === null) return null;

  const answer = (choice: QuitChoice): void => {
    if (busy) return;
    if (choice === 'cancel') {
      setPending(null);
      void host.answerQuit('cancel');
      return;
    }
    setBusy(true);
    const send = choice === 'stop_engine' ? requestShutdown(services) : Promise.resolve();
    void send
      .then(() => host.answerQuit(choice))
      .catch((err: unknown) => {
        setBusy(false);
        services.toasts.push({
          severity: 'error',
          message: `Could not quit: ${err instanceof Error ? err.message : 'the desktop shell did not answer'}.`,
          key: 'desktop.quit',
        });
      });
  };

  const { live } = pending;
  const liveItems: { readonly key: string; readonly glyph: string; readonly text: string }[] = [];
  if (live === null)
    liveItems.push({
      key: 'unknown',
      glyph: STATE_GLYPHS.warn,
      text: 'The Studio is not connected to the engine, so it cannot tell what is playing.',
    });
  else {
    if (live.armed) liveItems.push({ key: 'armed', glyph: STATE_GLYPHS.armed, text: 'Outputs are armed.' });
    if (live.playing) liveItems.push({ key: 'playing', glyph: STATE_GLYPHS.live, text: 'The transport is playing.' });
  }

  return (
    <Dialog
      title="Quit LuxGraph Studio?"
      description="The engine runs the show by itself. It can keep running after the Studio quits; open the Studio again to take over."
      onClose={() => {
        answer('cancel');
      }}
      initialFocus={keepRef}
      footer={
        <>
          <Button
            onClick={() => {
              answer('cancel');
            }}
          >
            Cancel
          </Button>
          <Button
            ref={stopRef}
            disabled={busy}
            onClick={() => {
              answer('stop_engine');
            }}
          >
            Stop engine and quit
          </Button>
          <Button
            ref={keepRef}
            armed={live?.armed === true}
            disabled={busy}
            onClick={() => {
              answer('keep_engine');
            }}
          >
            Quit Studio, keep show running
          </Button>
        </>
      }
    >
      <ul className={css.live} aria-label="What is live">
        {liveItems.map((item) => (
          <li key={item.key} className={css.liveItem}>
            <span aria-hidden="true">{item.glyph}</span>
            {item.text}
          </li>
        ))}
      </ul>
      {busy && (
        <p className={css.sentence} role="status">
          Quitting…
        </p>
      )}
    </Dialog>
  );
}
