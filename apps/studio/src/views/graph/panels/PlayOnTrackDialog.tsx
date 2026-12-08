/**
 * "Play on a track" (verification fix, M1c B2): puts the open graph into a
 * new clip slot of a content track, or onto a new track, as one undo entry
 * (`playOnTrack.ts`), optionally launches it (`clip.launch`), and re-opens
 * the editor on that clip instance so thumbnails and the inspector follow
 * what the stage shows.
 *
 * Owner: verification (B2).
 */

import { type ReactElement, useId, useMemo, useRef, useState } from 'react';
import { useStore } from 'zustand';

import { Button, Select } from '@/design';
import { type EntityId, newUlid } from '@/model';
import { Dialog, useServices } from '@/shell';

import { useClipState } from '../../perform/useClipState';
import { hasTrack, whenDoc } from './awaitDoc';
import { sendCommands } from './editAccess';
import * as css from './graphPanels.css';
import { openGraphIn } from './graphNavigation';
import { contentTracks, playOnTrackPlan, type TrackChoice } from './playOnTrack';

export interface PlayOnTrackDialogProps {
  readonly graph: EntityId;
  readonly graphName: string;
  readonly onClose: () => void;
}

const NEW = '__new__';

export function PlayOnTrackDialog({ graph, graphName, onClose }: PlayOnTrackDialogProps): ReactElement {
  const services = useServices();
  const view = useStore(services.store, (s) => s.doc.view);
  const tracks = useMemo(() => contentTracks(view), [view]);
  const clips = useClipState();
  const [target, setTarget] = useState<string>(NEW);
  const [trackName, setTrackName] = useState(graphName);
  const [clipName, setClipName] = useState(graphName);
  const [busy, setBusy] = useState(false);
  const nameRef = useRef<HTMLInputElement | null>(null);
  const ids = { track: useId(), clip: useId() };

  const choice: TrackChoice = target === NEW ? { kind: 'new', name: trackName } : { kind: 'track', track: target };
  const where =
    target === NEW
      ? `a new track “${trackName.trim() === '' ? clipName : trackName.trim()}”`
      : `a new slot on “${tracks.find((t) => t.id === target)?.name ?? ''}”`;

  const submit = async (launch: boolean): Promise<void> => {
    const name = clipName.trim() === '' ? graphName : clipName.trim();
    // Without clip.launch (clips.v1) the new slot becomes the track's autoplay slot instead.
    const viaAutoplay = launch && !clips.available;
    const plan = playOnTrackPlan(view, graph, name, choice, { clip: newUlid(), track: newUlid() }, viaAutoplay);
    if (plan === null) {
      services.toasts.push({ severity: 'warn', message: 'That track no longer exists.', key: 'graph:play' });
      return;
    }
    setBusy(true);
    const ok =
      (await sendCommands(services, plan.commands, `Play “${name}” on ${plan.trackName}`)) &&
      (await whenDoc(services, hasTrack(plan.track)));
    setBusy(false);
    if (!ok) return;
    if (launch && !viaAutoplay) clips.launch(plan.track, plan.slot);
    openGraphIn(services, {
      graph,
      instance: { kind: 'clip', track: plan.track, clip: plan.clip },
      ownerLabel: plan.ownerLabel,
    });
    services.toasts.push({
      severity: 'info',
      message: launch
        ? `${name} is playing on ${plan.trackName}.`
        : `${name} is in slot ${String(plan.slot + 1)} of ${plan.trackName}; launch it from Perform.`,
      key: 'graph:play',
    });
    onClose();
  };

  return (
    <Dialog
      title="Play on a track"
      description={`Adds “${graphName}” as a clip in ${where}. Launch it here or from Perform’s clip grid.`}
      onClose={onClose}
      initialFocus={nameRef}
      onSubmit={() => void submit(true)}
      footer={
        <div className={css.actions}>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={busy} onClick={() => void submit(false)}>
            Add clip
          </Button>
          <Button
            disabled={busy}
            title={
              clips.available
                ? 'Add the clip and launch it now'
                : 'Add the clip as the track’s autoplay slot: it plays at once and whenever the show loads'
            }
            onClick={() => void submit(true)}
          >
            {clips.available ? 'Add and launch' : 'Add and play'}
          </Button>
        </div>
      }
    >
      <div className={css.playBody}>
        <label htmlFor={ids.clip} className={css.paramLabel}>
          Clip name
        </label>
        <input
          id={ids.clip}
          ref={nameRef}
          className={css.textField}
          value={clipName}
          spellCheck={false}
          onChange={(e) => {
            setClipName(e.target.value);
          }}
        />
        <span className={css.paramLabel}>Track</span>
        <Select
          label="Track"
          value={target}
          options={[
            { value: NEW, label: 'New track', detail: 'adds a strip' },
            ...tracks.map((t) => ({
              value: t.id,
              label: t.name,
              detail: `${String(t.clip_slots.length)} slot${t.clip_slots.length === 1 ? '' : 's'}`,
            })),
          ]}
          onChange={setTarget}
        />
        {target === NEW && (
          <>
            <label htmlFor={ids.track} className={css.paramLabel}>
              New track name
            </label>
            <input
              id={ids.track}
              className={css.textField}
              value={trackName}
              spellCheck={false}
              onChange={(e) => {
                setTrackName(e.target.value);
              }}
            />
          </>
        )}
      </div>
    </Dialog>
  );
}
