/**
 * Send knobs (07 §13.2): one knob per bus with the send level (0–100%, one
 * undo entry per drag) and the pre/post-fader tap. A bus the strip does not
 * send to yet starts at 0; the first committed turn creates the send
 * (`MixerCommand::SetSend`).
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

import { Knob } from '@/design';
import { type BusDoc, mixerColor, mixerPaths, type SendDoc, type SendOwnerRef } from '@/model';
import { submitSet, useServices } from '@/shell';

import * as css from './perform.css';
import { submitMixer, useCommitGesture } from './performEdits';

export interface SendKnobsProps {
  readonly owner: SendOwnerRef;
  readonly ownerName: string;
  readonly sends: Readonly<Record<string, SendDoc>>;
  /** Buses this strip may send to (a bus never sends to itself). */
  readonly buses: readonly BusDoc[];
}

const percent = (v: number): string => `${String(Math.round(v * 100))}%`;

function ownerJson(owner: SendOwnerRef): { kind: 'track' | 'bus'; id: string } {
  return { kind: owner.kind, id: owner.id };
}

function SendKnob({
  owner,
  ownerName,
  bus,
  send,
}: {
  readonly owner: SendOwnerRef;
  readonly ownerName: string;
  readonly bus: BusDoc;
  readonly send: SendDoc | undefined;
}) {
  const services = useServices();
  const label = `${ownerName} send to ${bus.name}`;
  const gesture = useCommitGesture(send?.enabled === false ? 0 : (send?.amount ?? 0), (amount) =>
    !send?.enabled
      ? submitMixer(
          services,
          [
            {
              op: 'set_send',
              owner: ownerJson(owner),
              bus: bus.id,
              send: { amount, tap: send?.tap ?? 'Post', enabled: true },
            },
          ],
          label,
        )
      : submitSet(services, mixerPaths.sendField(owner, bus.id, 'amount'), amount, label),
  );
  const tap = send?.tap ?? 'Post';
  return (
    <div className={css.send}>
      <Knob
        size="compact"
        label={label}
        caption={bus.name}
        value={gesture.value}
        min={0}
        max={1}
        defaultValue={0}
        format={percent}
        color={mixerColor(bus.color)}
        onGestureStart={gesture.onGestureStart}
        onChange={gesture.onChange}
        onGestureEnd={gesture.onGestureEnd}
      />
      <button
        type="button"
        className={css.tap}
        aria-label={`${label}: ${tap === 'Pre' ? 'pre-fader' : 'post-fader'}`}
        aria-pressed={tap === 'Pre'}
        disabled={send === undefined}
        title={send === undefined ? 'Turn the send up first' : 'Toggle pre / post fader'}
        onClick={() =>
          void submitSet(
            services,
            mixerPaths.sendField(owner, bus.id, 'tap'),
            tap === 'Pre' ? 'Post' : 'Pre',
            `${label}: ${tap === 'Pre' ? 'post' : 'pre'}-fader`,
          )
        }
      >
        {tap}
      </button>
    </div>
  );
}

export function SendKnobs({ owner, ownerName, sends, buses }: SendKnobsProps): ReactNode {
  const targets = buses.filter((b) => !(owner.kind === 'bus' && b.id === owner.id));
  if (targets.length === 0) return null;
  return (
    <div className={`${css.zone.sends} ${css.sends}`} role="group" aria-label={`${ownerName} sends`}>
      {targets.map((b) => (
        <SendKnob key={b.id} owner={owner} ownerName={ownerName} bus={b} send={sends[b.id]} />
      ))}
    </div>
  );
}
