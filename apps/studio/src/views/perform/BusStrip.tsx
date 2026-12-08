/**
 * Bus strip (07 §13.2): bus chip, meter, opacity fader (0–100%, no cap),
 * mute, inserts and bus-to-bus sends. Buses have no live parameters (01 §5.2
 * maps only track strips and the master), so the fader previews locally and
 * commits one document `Set` on release.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

import { Fader, GlowChip, Toggle, tokens } from '@/design';
import { mixerColor, mixerPaths } from '@/model';
import { submitSet, useServices } from '@/shell';

import { InsertRack } from './InsertRack';
import * as css from './perform.css';
import { useDocGesture } from './performEdits';
import { SendKnobs } from './SendKnobs';
import { percent, StripMeter, useFaderLength, useStripGlow } from './stripParts';
import { meterPath, useMeters } from './useMeters';
import { useMixer } from './useMixer';

export interface BusStripProps {
  readonly bus: string;
}

export function BusStrip({ bus: id }: BusStripProps): ReactNode {
  const services = useServices();
  const mixer = useMixer();
  const meters = useMeters();
  const bus = mixer.buses.find((b) => b.id === id);
  const name = bus?.name ?? '';
  const color = bus === undefined ? '' : mixerColor(bus.color);
  const opacity = useDocGesture(mixerPaths.busStrip(id, 'opacity'), bus?.mixer.opacity ?? 1, `${name} opacity`);
  const [faderSlot, faderLength] = useFaderLength();
  const glow = useStripGlow({
    color: color || tokens.color.text.muted,
    mute: bus?.mixer.mute ?? false,
    opacity: opacity.value,
    intensity: bus?.mixer.intensity ?? 1,
    master: mixer.master.intensity,
  });
  if (bus === undefined) return null;

  return (
    <section
      className={css.busStrip}
      aria-label={`Bus ${name}`}
      data-testid={`bus-${id}`}
      data-mixer-strip
      data-muted={bus.mixer.mute || undefined}
    >
      <GlowChip color={color} source={glow} shape="bar" className={css.stripChip} />
      <div className={css.stripHead}>
        <span className={css.stripName}>{name}</span>
      </div>
      <div className={css.faderRow}>
        <div ref={faderSlot} className={css.faderSlot}>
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
          />
        </div>
        {meters.available && (
          <StripMeter
            label={`${name} level`}
            source={meters.source(meterPath.bus(id))}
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
            pressed={bus.mixer.mute}
            aria-label={`Mute bus ${name}`}
            onPressedChange={(on) => void submitSet(services, mixerPaths.busStrip(id, 'mute'), on, `Mute bus ${name}`)}
          >
            M
          </Toggle>
        </div>
      </div>
      <InsertRack owner={{ kind: 'bus', id }} ownerName={name} inserts={bus.inserts} color={color} />
      <SendKnobs owner={{ kind: 'bus', id }} ownerName={name} sends={bus.sends} buses={mixer.buses} />
    </section>
  );
}
