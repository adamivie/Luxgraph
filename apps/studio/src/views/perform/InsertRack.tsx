/**
 * Insert rack (07 §13.2): the ordered insert chain of a track, bus or the
 * master. Each insert has an enable LED (bypass), a wet/dry mix knob (one
 * undo entry per drag), move up/down (a `Set` of the reordered chain) and
 * remove (`MixerCommand::RemoveInsert`). Inserts are added from the graph
 * editor (M1c-B); the rack lists what the document holds.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

import { Button, Knob, Toggle, tokens } from '@/design';
import { type InsertDoc, type InsertOwnerRef, insertOwnerJson, mixerPaths } from '@/model';
import { submitSet, useServices } from '@/shell';

import * as css from './perform.css';
import { submitMixer, useDocGesture } from './performEdits';

export interface InsertRackProps {
  readonly owner: InsertOwnerRef;
  /** Owner display name, for labels ("Wash inserts"). */
  readonly ownerName: string;
  readonly inserts: readonly InsertDoc[];
  readonly color?: string;
}

const percent = (v: number): string => `${String(Math.round(v * 100))}%`;

function InsertRow({
  owner,
  ownerName,
  inserts,
  index,
  color,
}: {
  readonly owner: InsertOwnerRef;
  readonly ownerName: string;
  readonly inserts: readonly InsertDoc[];
  readonly index: number;
  readonly color: string;
}) {
  const services = useServices();
  const insert = inserts[index];
  const name = insert === undefined ? '' : insert.name || `Insert ${String(index + 1)}`;
  const mix = useDocGesture(mixerPaths.insertField(owner, index, 'mix'), insert?.mix ?? 1, `${name} mix`);
  if (insert === undefined) return null;

  const move = (to: number): void => {
    if (to < 0 || to >= inserts.length) return;
    const next = [...inserts];
    const [moved] = next.splice(index, 1);
    if (moved === undefined) return;
    next.splice(to, 0, moved);
    void submitSet(services, mixerPaths.insertList(owner), next, `Move ${name}`);
  };

  return (
    <li className={css.insert} data-bypassed={insert.bypass || undefined} aria-label={`Insert ${name}`}>
      <Toggle
        size="compact"
        pressed={!insert.bypass}
        aria-label={`Enable ${name}`}
        color={color}
        onPressedChange={(on) =>
          void submitSet(
            services,
            mixerPaths.insertField(owner, index, 'bypass'),
            !on,
            `${on ? 'Enable' : 'Bypass'} ${name}`,
          )
        }
      >
        {index + 1}
      </Toggle>
      <span className={css.insertName} title={name}>
        {name}
      </span>
      <Knob
        size="compact"
        hideText
        label={`${name} mix`}
        value={mix.value}
        min={0}
        max={1}
        defaultValue={1}
        format={percent}
        color={color}
        onGestureStart={mix.onGestureStart}
        onChange={mix.onChange}
        onGestureEnd={mix.onGestureEnd}
      />
      <span className={css.insertMix} aria-hidden>
        {percent(mix.value)}
      </span>
      <span className={css.insertActions}>
        <Button
          size="compact"
          iconOnly
          aria-label={`Move ${name} up`}
          disabled={index === 0}
          onClick={() => {
            move(index - 1);
          }}
        >
          ↑
        </Button>
        <Button
          size="compact"
          iconOnly
          aria-label={`Move ${name} down`}
          disabled={index === inserts.length - 1}
          onClick={() => {
            move(index + 1);
          }}
        >
          ↓
        </Button>
        <Button
          size="compact"
          iconOnly
          aria-label={`Remove ${name} from ${ownerName}`}
          onClick={() =>
            void submitMixer(
              services,
              [{ op: 'remove_insert', owner: insertOwnerJson(owner), insert: insert.id }],
              `Remove ${name}`,
            )
          }
        >
          ×
        </Button>
      </span>
    </li>
  );
}

export function InsertRack({
  owner,
  ownerName,
  inserts,
  color = tokens.color.text.secondary,
}: InsertRackProps): ReactNode {
  return (
    <div className={css.rackZone}>
      <div className={css.rackTitle}>
        Inserts
        {inserts.length > 0 && <span className={css.countChip}>{inserts.length}</span>}
      </div>
      {inserts.length === 0 ? (
        <div className={css.empty}>No inserts</div>
      ) : (
        <ul className={css.rack} aria-label={`${ownerName} inserts`}>
          {inserts.map((ins, i) => (
            <InsertRow key={ins.id} owner={owner} ownerName={ownerName} inserts={inserts} index={i} color={color} />
          ))}
        </ul>
      )}
    </div>
  );
}
