/**
 * Show mode basic (07 §14): the operator surface during a show. Big targets
 * (64 px): one card per track (live glow, mute, launch-free), the master
 * intensity fader, Blackout, Panic (hold to confirm) and the outputs-armed
 * state. The show lock (`sys.config.set {show_lock}`) is engaged here by an
 * admin; while it is engaged every client sees the lock banner and the engine
 * refuses edits from clients without the `show_lock` permission.
 *
 * Owner: design agent.
 */

import { type ReactNode, useEffect, useRef } from 'react';
import { useStore } from 'zustand';

import { Banner, Button, Fader, GlowChip, HoldButton, StatusChip, Toggle } from '@/design';
import { mixerColor, mixerPaths, type TrackDoc } from '@/model';
import { EmptyState, runAction, submitSet, useHasDocument, useLiveParam, useServices } from '@/shell';

import { useActiveOverlays } from '../output/ActiveTestsChip';
import { stopAllTests } from '../output/tests';
import { useLive } from '../perform/engineFeatures';
import { percent, useStripGlow } from '../perform/stripParts';
import { useMixer } from '../perform/useMixer';
import * as css from './show.css';
import { type ShowLockApi, useShowLock } from './useShowLock';

function lockMessage(lock: NonNullable<ShowLockApi['lock']>, exempt: boolean): string {
  const since = new Date(lock.since_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const who = lock.name || `client ${String(lock.by)}`;
  return exempt
    ? `Show locked by ${who} at ${since}. Your session may still edit.`
    : `Show locked by ${who} at ${since}. Edits are refused until an admin unlocks the show.`;
}

function TrackCard({ track, master }: { readonly track: TrackDoc; readonly master: number }) {
  const services = useServices();
  const color = mixerColor(track.color);
  const glow = useStripGlow({
    color,
    mute: track.mixer.mute,
    opacity: track.mixer.opacity,
    intensity: track.mixer.intensity,
    master,
    trackId: track.id,
  });
  return (
    <section className={css.card} aria-label={`Track ${track.name}`} data-muted={track.mixer.mute || undefined}>
      <GlowChip color={color} source={glow} shape="bar" className={css.chip} />
      <span className={css.cardName}>{track.name}</span>
      <div className={css.cardButtons}>
        <Toggle
          size="show"
          pressed={track.mixer.mute}
          aria-label={`Mute ${track.name}`}
          onPressedChange={(on) =>
            void submitSet(services, mixerPaths.trackStrip(track.id, 'mute'), on, `Mute ${track.name}`)
          }
        >
          Mute
        </Toggle>
        <Toggle
          size="show"
          pressed={track.mixer.solo}
          aria-label={`Solo ${track.name}`}
          onPressedChange={(on) =>
            void submitSet(services, mixerPaths.trackStrip(track.id, 'solo'), on, `Solo ${track.name}`)
          }
        >
          Solo
        </Toggle>
      </div>
    </section>
  );
}

function MasterCard() {
  const mixer = useMixer();
  const binding = useLiveParam(mixerPaths.masterIntensityParam, mixer.master.intensity);
  return (
    <section className={css.master} aria-label="Master">
      <Fader
        label="Master intensity"
        caption="Master"
        value={binding.value}
        min={0}
        max={1}
        defaultValue={1}
        format={percent}
        length={320}
        onGestureStart={binding.onGestureStart}
        onChange={binding.onChange}
        onGestureEnd={binding.onGestureEnd}
      />
    </section>
  );
}

/**
 * 07 §12 / §19.6 item 7: a test pattern cannot remain active in Show mode.
 * Entering Show (or a test started by another client while Show is open)
 * stops every test pattern and identify, with a toast.
 */
function useNoTestsInShow(live: boolean): void {
  const services = useServices();
  const running = useActiveOverlays().length;
  const stopping = useRef(false);
  useEffect(() => {
    if (!live || running === 0 || stopping.current) return;
    stopping.current = true;
    services.toasts.push({
      severity: 'info',
      message: `Show mode stopped ${String(running)} test pattern${running === 1 ? '' : 's'}.`,
      key: 'show:tests-stopped',
    });
    void stopAllTests(services).finally(() => {
      stopping.current = false;
    });
  }, [live, running, services]);
}

export function ShowMode(): ReactNode {
  const services = useServices();
  const hasDoc = useHasDocument();
  const live = useLive();
  useNoTestsInShow(live);
  const mixer = useMixer();
  const showLock = useShowLock();
  const blackout = useStore(services.store, (s) => s.status.engine?.blackout ?? false);
  const armed = useStore(services.store, (s) => s.status.engine?.armed ?? false);
  const { lock, canToggle, exempt, setLocked } = showLock;

  if (!hasDoc) {
    return (
      <EmptyState title="Show" next="Connect to an engine to run the show from here.">
        Show mode is the distraction-free operator surface: big track buttons, the master fader, Blackout and Panic.
      </EmptyState>
    );
  }

  const tracks = mixer.rows
    .map((r) => mixer.tracks.find((t) => t.id === r.id))
    .filter((t): t is TrackDoc => t !== undefined);
  const offline = live ? null : 'Not connected: safety commands cannot be sent.';

  return (
    <div className={css.root} data-testid="show-mode">
      <div className={css.header}>
        <h2 className={css.title}>Show</h2>
        <span className={css.headerEnd}>
          <StatusChip state={armed ? 'armed' : 'ok'} label={armed ? '◉ Armed' : 'Outputs safe'} lit={armed} />
          {lock !== null && <StatusChip state="warn" label="Locked" lit />}
          {canToggle ? (
            <Button size="touch" aria-pressed={lock !== null} onClick={() => void setLocked(lock === null)}>
              {lock === null ? 'Lock show' : 'Unlock show'}
            </Button>
          ) : (
            lock === null && <span className={css.lockedNote}>Only an admin can lock the show.</span>
          )}
        </span>
      </div>
      <div>{lock !== null && <Banner severity="warn" message={lockMessage(lock, exempt)} />}</div>
      <div className={css.body}>
        {tracks.length === 0 ? (
          <EmptyState title="No tracks" next="Tracks of the open project appear here.">
            Each track gets a big card with mute and solo.
          </EmptyState>
        ) : (
          <div className={css.tracks} role="group" aria-label="Tracks">
            {tracks.map((t) => (
              <TrackCard key={t.id} track={t} master={mixer.master.intensity} />
            ))}
          </div>
        )}
        <MasterCard />
      </div>
      <div className={css.safety} role="group" aria-label="Show safety">
        <Button
          size="show"
          variant="safety"
          aria-pressed={blackout}
          disabled={offline !== null}
          title={offline ?? 'Toggle blackout (Ctrl+Shift+B)'}
          onClick={() => void runAction(services, 'output.blackout')}
        >
          {blackout ? 'Release blackout' : 'Blackout'}
        </Button>
        <HoldButton
          size="show"
          variant="safety"
          disabled={offline !== null}
          title={offline ?? 'Hold to stop all output (Ctrl+Shift+Esc)'}
          onConfirm={() => void runAction(services, 'output.panic')}
        >
          Hold for Panic
        </HoldButton>
      </div>
    </div>
  );
}
