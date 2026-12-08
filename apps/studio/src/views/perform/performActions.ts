/**
 * Perform `UiAction`s (07 §13, §22.2), registered while Perform is mounted:
 * launch slot 1…8 on the selected track (`1`…`8`), stop the selected track,
 * stop all (Shift+Esc), mute / solo the selected strip (M / S).
 *
 * Owner: design agent.
 */

import { mixerPaths, readMixer, type TrackDoc } from '@/model';
import { type ShellServices, submitSet, type UiAction } from '@/shell';

import { type ClipStateApi } from './useClipState';

/** The selected track id (shell selection), if it is a track of the document. */
function selectedTrack(services: ShellServices): string | null {
  const sel = services.ui.getState().selection;
  return sel?.k === 'track' ? sel.id : null;
}

function trackOf(services: ShellServices, id: string): TrackDoc | null {
  return readMixer(services.store.getState().doc.view['mixer']).tracks.find((t) => t.id === id) ?? null;
}

export function createPerformActions(services: ShellServices, clips: () => ClipStateApi): readonly UiAction[] {
  const launchable = (): boolean => clips().available && selectedTrack(services) !== null;
  const launch: UiAction[] = Array.from({ length: 8 }, (_, i) => ({
    id: `mixer.launch.${String(i + 1)}`,
    label: `Launch slot ${String(i + 1)} on the selected track`,
    group: 'mixer',
    keywords: ['clip', 'launch', 'slot'],
    defaultKeys: [String(i + 1)],
    scope: 'perform',
    permission: 'live.launch',
    when: (ctx) => ctx.connected && launchable(),
    run: () => {
      const t = selectedTrack(services);
      if (t !== null) clips().launch(t, i);
    },
  }));

  const toggle = (field: 'mute' | 'solo', key: string, verb: string): UiAction => ({
    id: `mixer.${field}`,
    label: `${verb} the selected track`,
    group: 'mixer',
    keywords: [field, 'track', 'strip'],
    defaultKeys: [key],
    scope: 'perform',
    when: (ctx) => ctx.connected && selectedTrack(services) !== null,
    run: async () => {
      const id = selectedTrack(services);
      if (id === null) return;
      const t = trackOf(services, id);
      if (t === null) return;
      const on = !t.mixer[field];
      await submitSet(services, mixerPaths.trackStrip(id, field), on, `${on ? verb : `Un${field}`} ${t.name}`);
    },
  });

  return [
    ...launch,
    {
      id: 'mixer.stopTrack',
      label: 'Stop clips on the selected track',
      group: 'mixer',
      keywords: ['clip', 'stop'],
      scope: 'perform',
      permission: 'live.launch',
      when: (ctx) => ctx.connected && launchable(),
      run: () => {
        const t = selectedTrack(services);
        if (t !== null) clips().stop(t);
      },
    },
    {
      id: 'mixer.stopAll',
      label: 'Stop all clips',
      group: 'mixer',
      keywords: ['clip', 'stop', 'all'],
      defaultKeys: ['Shift+Escape'],
      scope: 'perform',
      permission: 'live.launch',
      when: (ctx) => ctx.connected && clips().available,
      run: () => {
        clips().stop();
      },
    },
    toggle('mute', 'M', 'Mute'),
    toggle('solo', 'S', 'Solo'),
  ];
}
