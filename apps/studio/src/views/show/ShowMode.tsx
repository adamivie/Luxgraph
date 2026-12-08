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
import { type LiveSetParams } from '@/net';
import { useNavigate } from '@/router';
import {
  EmptyState,
  LiveControlBadges,
  MODES,
  runAction,
  useHasDocument,
  useLiveParam,
  useServices,
  useShowLockNotices,
} from '@/shell';

import { useActiveOverlays } from '../output/ActiveTestsChip';
import { stopAllTests } from '../output/tests';
import { useLive } from '../perform/engineFeatures';
import { percent, useStripGlow } from '../perform/stripParts';
import { useMixer } from '../perform/useMixer';
import { FloatingPreview } from '../stage/PreviewPip';
import * as css from './show.css';
import { type ShowLockApi, useShowLock } from './useShowLock';

function lockMessage(lock: NonNullable<ShowLockApi['lock']>, exempt: boolean): string {
  const since = new Date(lock.since_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  const who = lock.name || `client ${String(lock.by)}`;
  return exempt
    ? `Show locked by ${who} at ${since}. Your session may still edit.`
    : `Show locked by ${who} at ${since}. Edits are refused until an admin unlocks the show.`;
}

/**
 * Show mode controls are live-only (07 §4.7, §27.6 test 3): mute is a
 * `live.set` on the track's live mute parameter, never a document edit, so a
 * show leaves no undo entries and works under the show lock. Solo has no live
 * parameter in M1; it is shown as state only (document edits are not
 * available in Show mode, 07 §19.6).
 */
function TrackCard({ track, master }: { readonly track: TrackDoc; readonly master: number }) {
  const services = useServices();
  const client = services.host.connection?.client;
  const muteParam = mixerPaths.trackParam(track.id, 'mute');
  const mute = useLiveParam(muteParam, track.mixer.mute ? 1 : 0);
  const muted = mute.value > 0.5;
  const color = mixerColor(track.color);
  const glow = useStripGlow({
    color,
    mute: muted,
    opacity: track.mixer.opacity,
    intensity: track.mixer.intensity,
    master,
    trackId: track.id,
  });
  return (
    <section className={css.card} aria-label={`Track ${track.name}`} data-muted={muted || undefined}>
      <GlowChip color={color} source={glow} shape="bar" className={css.chip} />
      <span className={css.cardName}>{track.name}</span>
      <div className={css.cardButtons}>
        <Toggle
          size="show"
          pressed={muted}
          aria-label={`Mute ${track.name}`}
          onPressedChange={(on) => {
            const params: LiveSetParams = { path: muteParam, value: on };
            if (client?.notify('live.set', params) !== true) {
              services.toasts.push({
                severity: 'warn',
                message: `Mute ${track.name}: not connected to the engine.`,
                key: 'live:offline',
              });
            }
          }}
        >
          Mute
        </Toggle>
        {track.mixer.solo && <StatusChip state="info" label="Solo" lit />}
      </div>
      <div className={css.cardBadges}>
        <LiveControlBadges binding={mute} label={`Mute ${track.name}`} size="show" />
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
        badge={<LiveControlBadges binding={binding} label="Master intensity" size="show" />}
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

/**
 * The lock banner, with the last refusal or declined mode switch said inline
 * (07 §14.4, W6), and after an unlock the way back to the mode the lock left.
 */
function ShowLockBanners({ lock, exempt }: { lock: ShowLockApi['lock']; exempt: boolean }): ReactNode {
  const notices = useShowLockNotices();
  const navigate = useNavigate();
  if (lock !== null) {
    const who = lock.name || `client ${String(lock.by)}`;
    const extra =
      notices.refused !== null
        ? ` ${notices.refused} refused: show locked by ${who}.`
        : notices.blocked !== null
          ? ` ${MODES[notices.blocked].label} is not available: show locked by ${who}.`
          : '';
    return (
      <div>
        <Banner severity={extra === '' ? 'warn' : 'error'} message={`${lockMessage(lock, exempt)}${extra}`} />
      </div>
    );
  }
  const unlocked = notices.unlocked;
  if (unlocked === null) return <div />;
  return (
    <div>
      <Banner
        severity="info"
        message={`Show unlocked by ${unlocked.by}.`}
        action={{
          label: `Back to ${MODES[unlocked.back].label}`,
          run: () => {
            navigate(MODES[unlocked.back].path);
          },
        }}
        onDismiss={notices.dismissUnlocked}
      />
    </div>
  );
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
  const { lock, canToggle, admin, exempt, setLocked } = showLock;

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
      {/* Above the safety row: the preview never covers BLACKOUT / PANIC (07 §6.1, §14). */}
      <FloatingPreview mode="show" bottom={150} />
      <div className={css.header}>
        <h2 className={css.title}>Show</h2>
        <span className={css.headerEnd}>
          <StatusChip state={armed ? 'armed' : 'ok'} label={armed ? 'Armed' : 'Outputs safe'} lit={armed} />
          {lock !== null && <StatusChip state="warn" label="Locked" lit />}
          {admin ? (
            <Button
              size="touch"
              aria-pressed={lock !== null}
              disabled={!canToggle}
              title={canToggle ? undefined : 'Not connected to the engine: the lock is unchanged until it reconnects.'}
              onClick={() => void setLocked(lock === null)}
            >
              {lock === null ? 'Lock show' : 'Unlock show'}
            </Button>
          ) : (
            lock === null && <span className={css.lockedNote}>Only an admin can lock the show.</span>
          )}
        </span>
      </div>
      <ShowLockBanners lock={lock} exempt={exempt} />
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
