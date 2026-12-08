/**
 * Clip grid (07 §13.3): one column per track, one row per scene, the slot
 * contents from the document and the playing / queued state from
 * `clips.state`. Launch (`clip.launch`) and stop (`clip.stop`) need the
 * engine's `clips.v1` feature; without it the grid is read-only and says why.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

import { Button, ClipSlot, type ClipSlotState } from '@/design';
import { type ClipSlotDoc, mixerColor, type TrackClipState } from '@/model';
import { EmptyState } from '@/shell';

import * as css from './perform.css';
import { type ClipStateApi } from './useClipState';
import { useMixer } from './useMixer';

export interface ClipGridProps {
  readonly clips: ClipStateApi;
}

/** Display state of one slot. */
export function slotState(
  slot: ClipSlotDoc | undefined,
  index: number,
  state: TrackClipState | undefined,
): ClipSlotState {
  if (slot === undefined || slot.clip === null) return 'empty';
  if (state?.playing === index) return state.queued !== null && state.queued !== index ? 'stopping' : 'playing';
  if (state?.queued === index) return 'queued';
  return 'stopped';
}

export function ClipGrid({ clips }: ClipGridProps): ReactNode {
  const mixer = useMixer();
  const rows = mixer.rows
    .map((r) => mixer.tracks.find((t) => t.id === r.id))
    .filter((t): t is NonNullable<typeof t> => t !== undefined);

  if (mixer.scenes === 0 || rows.length === 0) {
    return (
      <EmptyState title="No clips yet" next="Clips are added to track slots from the Content editors (M1c-B).">
        Each track has a column of clip slots; launch one to play it on its track.
      </EmptyState>
    );
  }

  const reason = clips.unavailableReason;
  const scenes = Array.from({ length: mixer.scenes }, (_, i) => i);
  return (
    <div className={css.gridWrap}>
      <table className={css.grid} aria-label="Clip grid">
        <thead>
          <tr>
            <th scope="col" className={css.sceneHead}>
              Scene
            </th>
            {rows.map((t) => (
              <th key={t.id} scope="col" className={css.gridHead}>
                {t.name}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {scenes.map((s) => (
            <tr key={s}>
              <th scope="row" className={css.sceneHead}>
                {s + 1}
              </th>
              {rows.map((t) => {
                const slot = t.clip_slots[s];
                const state = slotState(slot, s, clips.tracks.get(t.id));
                const name = slot?.clip?.name ?? '';
                return (
                  <td key={t.id} title={reason ?? undefined}>
                    <ClipSlot
                      state={state}
                      name={name}
                      color={mixerColor(t.color)}
                      hasStop={slot?.has_stop ?? true}
                      disabled={reason !== null}
                      onLaunch={() => {
                        // An empty slot with a stop button stops the track (07 §13.3).
                        if (state === 'empty') clips.stop(t.id);
                        else clips.launch(t.id, s);
                      }}
                    />
                  </td>
                );
              })}
            </tr>
          ))}
          <tr>
            <th scope="row" className={css.sceneHead}>
              Stop
            </th>
            {rows.map((t) => (
              <td key={t.id}>
                <Button
                  size="compact"
                  aria-label={`Stop ${t.name}`}
                  disabled={reason !== null || (clips.tracks.get(t.id)?.playing ?? null) === null}
                  title={reason ?? `Stop ${t.name}`}
                  onClick={() => {
                    clips.stop(t.id);
                  }}
                >
                  ■
                </Button>
              </td>
            ))}
          </tr>
        </tbody>
      </table>
      <div className={css.gridNote}>
        {reason ?? 'Click a slot or press 1–8 to launch on the selected track; Shift+Esc stops all.'}
      </div>
    </div>
  );
}
