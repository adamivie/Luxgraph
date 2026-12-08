/**
 * Master strip (07 §13.2): pre/post meters, the master intensity fader
 * (0–100%, no cap; `live.set` during a gesture, one commit on release), the
 * outputs-armed and blackout state, the Blackout safety button (the
 * registered `output.blackout` action, so permission and connection rules are
 * the shell's) and the master inserts.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';
import { useStore } from 'zustand';

import { Button, Fader, StatusChip, tokens } from '@/design';
import { mixerPaths } from '@/model';
import { LiveControlBadges, runAction, useLiveParam, useServices } from '@/shell';

import { useLive } from './engineFeatures';
import { InsertRack } from './InsertRack';
import * as css from './perform.css';
import { percent, StripMeter, useFaderLength } from './stripParts';
import { useMeters } from './useMeters';
import { useMixer } from './useMixer';

export function MasterStrip(): ReactNode {
  const services = useServices();
  const mixer = useMixer();
  const meters = useMeters();
  const live = useLive();
  const blackout = useStore(services.store, (s) => s.status.engine?.blackout ?? false);
  const armed = useStore(services.store, (s) => s.status.engine?.armed ?? false);
  const binding = useLiveParam(mixerPaths.masterIntensityParam, mixer.master.intensity);
  const [faderSlot, faderLength] = useFaderLength();

  return (
    <section className={css.masterStrip} aria-label="Master" data-testid="strip-master" data-focus-key="track:master">
      <div className={css.stripHead}>
        <span className={css.stripName}>Master</span>
      </div>
      <div className={`${css.zone.top} ${css.chips}`}>
        <StatusChip state={armed ? 'armed' : 'ok'} label={armed ? 'Armed' : 'Safe'} lit={armed} />
        {blackout && <StatusChip state="error" label="Blackout" lit />}
      </div>
      <div className={css.faderRow}>
        {meters.available && (
          <div className={css.meterCol}>
            <StripMeter
              label="Master level before intensity"
              source={meters.master('pre')}
              color={tokens.color.state.ok}
              length={faderLength}
              stale={meters.stale}
            />
            <span className={css.meterCaption}>Pre</span>
          </div>
        )}
        <div ref={faderSlot} className={css.faderSlot} data-focus-key={`param:${mixerPaths.masterIntensityParam}`}>
          <Fader
            label="Master intensity"
            caption="Intensity"
            value={binding.value}
            min={0}
            max={1}
            defaultValue={1}
            format={percent}
            length={faderLength}
            onGestureStart={binding.onGestureStart}
            onChange={binding.onChange}
            onGestureEnd={binding.onGestureEnd}
            badge={<LiveControlBadges binding={binding} label="Master intensity" />}
          />
        </div>
        {meters.available && (
          <div className={css.meterCol}>
            <StripMeter
              label="Master output level"
              source={meters.master('post')}
              color={tokens.color.state.ok}
              length={faderLength}
              stale={meters.stale}
            />
            <span className={css.meterCaption}>Post</span>
          </div>
        )}
      </div>
      <div className={css.zone.controls}>
        <Button
          variant="safety"
          className={css.full}
          aria-pressed={blackout}
          disabled={!live}
          title={live ? 'Toggle blackout (Ctrl+Shift+B)' : 'Not connected: blackout cannot be sent'}
          onClick={() => void runAction(services, 'output.blackout')}
        >
          {blackout ? 'Release blackout' : 'Blackout'}
        </Button>
      </div>
      <InsertRack owner={{ kind: 'master' }} ownerName="Master" inserts={mixer.master.inserts} />
    </section>
  );
}
