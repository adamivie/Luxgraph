/**
 * Channel strip (07 §13.2): track chip (live glow), name, group fold, meter,
 * intensity knob, opacity fader (0–100%, no cap), mute / solo, blend mode,
 * insert rack and sends. Opacity and intensity stream `live.set` during a
 * gesture and commit once on release (one undo entry); toggles and the blend
 * mode are document edits with optimistic prediction.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

import { Fader, GlowChip, Knob, Toggle, tokens } from '@/design';
import { BLEND_MODE_NAMES, groupOf, mixerColor, mixerPaths } from '@/model';
import {
  LiveControlBadges,
  MenuButton,
  submitSet,
  useContextMenu,
  useLiveParam,
  useServices,
  useShellUi,
} from '@/shell';

import { InsertRack } from './InsertRack';
import * as css from './perform.css';
import { SendKnobs } from './SendKnobs';
import { meterPath, useMeters } from './useMeters';
import { useMixer } from './useMixer';
import { gain, percent, StripMeter, useFaderLength, useStripGlow } from './stripParts';

export interface ChannelStripProps {
  readonly track: string;
  /** Group nesting depth (0 = top level). */
  readonly depth?: number;
}

export function ChannelStrip({ track: id, depth = 0 }: ChannelStripProps): ReactNode {
  const services = useServices();
  const mixer = useMixer();
  const meters = useMeters();
  const track = mixer.tracks.find((t) => t.id === id);
  const selected = useShellUi((s) => s.selection?.k === 'track' && s.selection.id === id);
  const color = track === undefined ? '' : mixerColor(track.color);
  const strip = track?.mixer;
  const opacity = useLiveParam(mixerPaths.trackParam(id, 'opacity'), strip?.opacity ?? 1);
  const intensity = useLiveParam(mixerPaths.trackParam(id, 'intensity'), strip?.intensity ?? 1);
  const muteLive = useLiveParam(mixerPaths.trackParam(id, 'mute'), strip?.mute === true ? 1 : 0);
  const [faderSlot, faderLength] = useFaderLength();
  const glow = useStripGlow({
    color: color || tokens.color.text.muted,
    mute: strip?.mute ?? false,
    opacity: strip?.opacity ?? 1,
    intensity: strip?.intensity ?? 1,
    master: mixer.master.intensity,
    trackId: id,
  });
  const name = track?.name ?? '';
  const set = (field: 'mute' | 'solo' | 'opacity' | 'intensity' | 'blend', value: unknown, label: string): void => {
    void submitSet(services, mixerPaths.trackStrip(id, field), value, label);
  };
  const select = (): void => {
    services.ui.getState().select({ k: 'track', id });
  };
  const menu = useContextMenu(`${name} track`, () => [
    {
      label: strip?.mute === true ? 'Unmute' : 'Mute',
      onSelect: () => {
        set('mute', strip?.mute !== true, `Mute ${name}`);
      },
    },
    {
      label: strip?.solo === true ? 'Unsolo' : 'Solo',
      onSelect: () => {
        set('solo', strip?.solo !== true, `Solo ${name}`);
      },
    },
    {
      label: 'Reset opacity',
      separatorBefore: true,
      onSelect: () => {
        set('opacity', 1, `Reset ${name} opacity`);
      },
    },
    {
      label: 'Reset intensity',
      onSelect: () => {
        set('intensity', 1, `Reset ${name} intensity`);
      },
    },
    { label: 'Show in inspector', separatorBefore: true, onSelect: select },
  ]);
  if (track === undefined || strip === undefined) return null;
  const group = groupOf(track.kind);
  const folded = mixer.folded.has(id);
  const depthClass = css.depth[Math.min(3, depth) as 0 | 1 | 2 | 3];

  return (
    <section
      className={`${css.strip} ${depthClass}`}
      aria-label={`Track ${name}`}
      data-testid={`strip-${id}`}
      data-mixer-strip
      data-focus-key={`track:${id}`}
      data-selected={selected || undefined}
      data-muted={strip.mute || undefined}
      onPointerDownCapture={select}
      onFocusCapture={select}
      {...menu}
    >
      <GlowChip color={color} source={glow} shape="bar" className={css.stripChip} />
      <div className={css.stripHead}>
        {group !== null && (
          <button
            type="button"
            className={css.foldButton}
            aria-expanded={!folded}
            aria-label={`${folded ? 'Unfold' : 'Fold'} group ${name}`}
            onClick={() =>
              void submitSet(services, mixerPaths.groupFolded(id), !folded, `${folded ? 'Unfold' : 'Fold'} ${name}`)
            }
          >
            {folded ? '▸' : '▾'}
          </button>
        )}
        <button type="button" className={css.stripName} aria-label={`Select track ${name}`} onClick={select}>
          {name}
        </button>
      </div>
      <div className={css.zone.top}>
        <Knob
          label={`${name} intensity`}
          caption="Intensity"
          value={intensity.value}
          min={0}
          max={4}
          defaultValue={1}
          format={gain}
          color={color}
          onGestureStart={intensity.onGestureStart}
          onChange={intensity.onChange}
          onGestureEnd={intensity.onGestureEnd}
          liveOverride={intensity.live}
          badge={<LiveControlBadges binding={intensity} label={`${name} intensity`} />}
        />
      </div>
      <div className={css.faderRow}>
        <div ref={faderSlot} className={css.faderSlot} data-focus-key={`param:${mixerPaths.trackParam(id, 'opacity')}`}>
          <Fader
            label={`${name} opacity`}
            caption="Opacity"
            value={opacity.value}
            min={0}
            max={1}
            defaultValue={1}
            format={percent}
            color={color}
            length={faderLength}
            onGestureStart={opacity.onGestureStart}
            onChange={opacity.onChange}
            onGestureEnd={opacity.onGestureEnd}
            badge={<LiveControlBadges binding={opacity} label={`${name} opacity`} />}
          />
        </div>
        {meters.available && (
          <StripMeter
            label={`${name} level`}
            source={meters.source(meterPath.track(id))}
            color={color}
            length={faderLength}
            stale={meters.stale}
          />
        )}
      </div>
      <div className={css.zone.controls}>
        <div className={css.buttons}>
          <Toggle
            size="compact"
            pressed={strip.mute}
            aria-label={`Mute ${name}`}
            onPressedChange={(on) => {
              set('mute', on, `Mute ${name}`);
            }}
          >
            M
          </Toggle>
          {muteLive.live && (
            <span className={css.toggleBadge}>
              <LiveControlBadges binding={muteLive} label={`Mute ${name}`} />
            </span>
          )}
          <Toggle
            size="compact"
            pressed={strip.solo}
            aria-label={`Solo ${name}`}
            onPressedChange={(on) => {
              set('solo', on, `Solo ${name}`);
            }}
          >
            S
          </Toggle>
        </div>
        <MenuButton
          size="compact"
          className={css.full}
          label={`${name} blend mode`}
          aria-label={`${name} blend mode: ${strip.blend}`}
          items={() =>
            BLEND_MODE_NAMES.map((b) => ({
              label: b,
              checked: b === strip.blend,
              onSelect: () => {
                set('blend', b, `Blend ${name}: ${b}`);
              },
            }))
          }
        >
          {strip.blend}
        </MenuButton>
      </div>
      <InsertRack owner={{ kind: 'track', id }} ownerName={name} inserts={track.inserts} color={color} />
      <SendKnobs owner={{ kind: 'track', id }} ownerName={name} sends={track.sends} buses={mixer.buses} />
    </section>
  );
}
