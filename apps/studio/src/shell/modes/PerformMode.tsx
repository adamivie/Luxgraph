/**
 * Perform (07 §6.2, M1 scope): a basic mixer — one strip per track bound to
 * the document mirror (opacity, intensity, mute, solo, blend) plus the master
 * intensity. Continuous controls stream `live.set` and commit on release;
 * toggles and the blend menu are document edits with optimistic prediction.
 */

import { type RefObject, useLayoutEffect, useRef, useState } from 'react';

import { Fader, GlowChip, Knob, Toggle } from '@/design';

import { submitSet } from '../engine/edits';
import { BLEND_MODES, paths, type TrackView } from '../engine/docModel';
import { useHasDocument, useMasterIntensity, useTracks } from '../engine/useDoc';
import { useLiveParam } from '../engine/useLiveParam';
import { MenuButton, useContextMenu } from '../menus/Menu';
import { useServices, useShellUi } from '../services';
import { EmptyState } from './EmptyState';
import * as css from './modes.css';

const percent = (v: number): string => `${String(Math.round(v * 100))}%`;
const gain = (v: number): string => `×${v.toFixed(2)}`;

/** Fader travel bounds (px) and the room its label/value text needs below the groove. */
const FADER_MIN = 120;
const FADER_MAX = 520;
const FADER_TEXT = 52;
const FADER_DEFAULT = 180;

/**
 * Fader travel that fills its slot, so strips use the full mixer height (a
 * long throw is also finer control). Re-measures when the slot resizes; in
 * environments without layout (jsdom, height 0) it keeps the default.
 */
function useFaderLength(): [RefObject<HTMLDivElement | null>, number] {
  const ref = useRef<HTMLDivElement>(null);
  const [length, setLength] = useState(FADER_DEFAULT);
  useLayoutEffect(() => {
    const el = ref.current;
    if (el === null) return undefined;
    const measure = (): void => {
      const h = el.clientHeight;
      if (h <= 0) return;
      setLength(Math.round(Math.min(FADER_MAX, Math.max(FADER_MIN, h - FADER_TEXT))));
    };
    measure();
    if (typeof ResizeObserver !== 'function') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }, []);
  return [ref, length];
}

function TrackStrip({ track, selected }: { track: TrackView; selected: boolean }) {
  const services = useServices();
  const { ui: shellUi } = services;
  const opacity = useLiveParam(paths.trackMixerParam(track.id, 'opacity'), track.mixer.opacity);
  const intensity = useLiveParam(paths.trackMixerParam(track.id, 'intensity'), track.mixer.intensity);
  const [faderSlot, faderLength] = useFaderLength();
  const select = (): void => {
    shellUi.getState().select({ k: 'track', id: track.id });
  };
  const menu = useContextMenu(`${track.name} track`, () => [
    {
      label: track.mixer.mute ? 'Unmute' : 'Mute',
      onSelect: () =>
        void submitSet(services, paths.trackMixerDoc(track.id, 'mute'), !track.mixer.mute, `Mute ${track.name}`),
    },
    {
      label: track.mixer.solo ? 'Unsolo' : 'Solo',
      onSelect: () =>
        void submitSet(services, paths.trackMixerDoc(track.id, 'solo'), !track.mixer.solo, `Solo ${track.name}`),
    },
    {
      label: 'Reset opacity',
      separatorBefore: true,
      onSelect: () =>
        void submitSet(services, paths.trackMixerDoc(track.id, 'opacity'), 1, `Reset ${track.name} opacity`),
    },
    {
      label: 'Reset intensity',
      onSelect: () =>
        void submitSet(services, paths.trackMixerDoc(track.id, 'intensity'), 1, `Reset ${track.name} intensity`),
    },
    { label: 'Show in inspector', separatorBefore: true, onSelect: select },
  ]);

  return (
    <section
      className={css.strip}
      aria-label={`Track ${track.name}`}
      data-focus-key={`track:${track.id}`}
      data-selected={selected || undefined}
      data-muted={track.mixer.mute || undefined}
      onPointerDownCapture={select}
      onFocusCapture={select}
      {...menu}
    >
      <GlowChip
        color={track.color}
        intensity={track.mixer.mute ? 0 : track.mixer.opacity}
        shape="bar"
        className={css.stripChip}
      />
      <button type="button" className={css.stripHead} aria-label={`Select track ${track.name}`} onClick={select}>
        <span className={css.stripName}>{track.name}</span>
      </button>
      <Knob
        label={`${track.name} intensity`}
        value={intensity.value}
        min={0}
        max={4}
        defaultValue={1}
        format={gain}
        color={track.color}
        onGestureStart={intensity.onGestureStart}
        onChange={intensity.onChange}
        onGestureEnd={intensity.onGestureEnd}
      />
      <div
        ref={faderSlot}
        className={css.faderSlot}
        data-focus-key={`param:${paths.trackMixerParam(track.id, 'opacity')}`}
      >
        <Fader
          label={`${track.name} opacity`}
          value={opacity.value}
          min={0}
          max={1}
          defaultValue={1}
          format={percent}
          color={track.color}
          length={faderLength}
          onGestureStart={opacity.onGestureStart}
          onChange={opacity.onChange}
          onGestureEnd={opacity.onGestureEnd}
        />
      </div>
      <div className={css.stripButtons}>
        <Toggle
          size="compact"
          pressed={track.mixer.mute}
          aria-label={`Mute ${track.name}`}
          onPressedChange={(on) =>
            void submitSet(services, paths.trackMixerDoc(track.id, 'mute'), on, `Mute ${track.name}`)
          }
        >
          M
        </Toggle>
        <Toggle
          size="compact"
          pressed={track.mixer.solo}
          aria-label={`Solo ${track.name}`}
          onPressedChange={(on) =>
            void submitSet(services, paths.trackMixerDoc(track.id, 'solo'), on, `Solo ${track.name}`)
          }
        >
          S
        </Toggle>
      </div>
      <MenuButton
        size="compact"
        className={css.blendButton}
        label={`${track.name} blend mode`}
        aria-label={`${track.name} blend mode: ${track.mixer.blend}`}
        items={() =>
          BLEND_MODES.map((b) => ({
            label: b,
            checked: b === track.mixer.blend,
            onSelect: () =>
              void submitSet(services, paths.trackMixerDoc(track.id, 'blend'), b, `Blend ${track.name}: ${b}`),
          }))
        }
      >
        {track.mixer.blend}
      </MenuButton>
    </section>
  );
}

function MasterStrip() {
  const master = useMasterIntensity();
  const binding = useLiveParam(paths.masterIntensityParam, master);
  const [faderSlot, faderLength] = useFaderLength();
  return (
    <section className={css.masterStrip} aria-label="Master" data-focus-key="track:master">
      <span className={css.stripHead}>
        <span className={css.stripName}>Master</span>
      </span>
      <div ref={faderSlot} className={css.faderSlot}>
        <Fader
          label="Master intensity"
          value={binding.value}
          min={0}
          max={1}
          defaultValue={1}
          format={percent}
          length={faderLength}
          onGestureStart={binding.onGestureStart}
          onChange={binding.onChange}
          onGestureEnd={binding.onGestureEnd}
        />
      </div>
    </section>
  );
}

export function PerformMode() {
  const tracks = useTracks();
  const hasDoc = useHasDocument();
  const selection = useShellUi((s) => s.selection);
  if (!hasDoc) {
    return (
      <EmptyState title="Perform" next="Connect to an engine to mix its tracks here.">
        The mixer shows one strip per track of the open project: opacity, intensity, mute, solo and blend.
      </EmptyState>
    );
  }
  return (
    <div className={css.modeRoot}>
      <header className={css.modeHeader}>
        <h2 className={css.modeTitle}>Mixer</h2>
        <span className={css.modeSubtitle}>
          {tracks.length === 1 ? '1 track' : `${String(tracks.length)} tracks`} · drag, scroll or use the arrow keys
        </span>
      </header>
      {tracks.length === 0 ? (
        <EmptyState title="No tracks yet" next="Track editing arrives with the Content editors (M1c).">
          This project has no mixer tracks. Tracks created by the engine or another client appear here immediately.
        </EmptyState>
      ) : (
        <div className={css.mixer} role="group" aria-label="Mixer">
          {tracks.map((t) => (
            <TrackStrip key={t.id} track={t} selected={selection?.k === 'track' && selection.id === t.id} />
          ))}
          <MasterStrip />
        </div>
      )}
    </div>
  );
}
