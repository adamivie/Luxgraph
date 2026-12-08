/**
 * Colour-order wizard (09 C.4): lights one wire byte of the port's first
 * pixels at a time (`output.wire_byte`, full level) and asks which colour
 * the person sees; once every byte is answered and they form a valid order
 * it applies it (`output.color_order.apply`, one undo entry). Nothing is
 * written on an invalid set of answers; Restart asks again. Closing turns the
 * test byte off.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useEffect } from 'react';

import { Button } from '@/design';
import { type SeenColor } from '@/gen/proto';
import {
  colorOrderText,
  colorOrderWizard,
  type ColorOrderWizardEvent,
  type ColorOrderWizardState,
  effectiveOrder,
  portChannels,
  portLabel,
  spacedOrder,
} from '@/model';
import { Dialog, useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { engineRequest, useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';
import { patchDataFor } from './usePatchData';

export interface ColorOrderWizardProps {
  readonly controller: string;
  readonly port: number;
  readonly onClose: () => void;
}

const ANSWERS: readonly { readonly seen: SeenColor; readonly label: string }[] = [
  { seen: 'red', label: 'Red' },
  { seen: 'green', label: 'Green' },
  { seen: 'blue', label: 'Blue' },
  { seen: 'white', label: 'White' },
  { seen: 'nothing', label: 'Nothing' },
];

const IDLE: ColorOrderWizardState = { step: 'idle' };

export function ColorOrderWizard({ controller, port, onClose }: ColorOrderWizardProps): ReactNode {
  const services = useServices();
  const doc = useStageDoc();
  const output = useOutputStoreApi();
  const state = useOutputUi((s) => s.wizard) ?? IDLE;
  const c = doc.controllers[controller];
  const p = c?.ports.find((x) => x.index === port);
  const channels = p === undefined ? 3 : portChannels(p);
  const dispatch = (e: ColorOrderWizardEvent): ColorOrderWizardState => {
    const next = colorOrderWizard(output.getState().wizard ?? IDLE, e);
    output.getState().setWizard(next);
    return next;
  };

  // Light the byte being asked about; turn it off when the wizard leaves asking or closes.
  const asking = state.step === 'asking' ? state.byte : null;
  useEffect(() => {
    if (asking === null) return;
    void engineRequest(services, 'output.wire_byte', { controller, port, byte: asking, on: true }, 'Light channel');
  }, [services, controller, port, asking]);
  useEffect(
    () => () => {
      void engineRequest(services, 'output.wire_byte', { controller, port, byte: 0, on: false }, 'Stop channel', {
        quiet: true,
      });
    },
    [services, controller, port],
  );

  if (c === undefined || p === undefined)
    return (
      <Dialog title="Colour order" onClose={onClose}>
        <p className={css.hint}>This port no longer exists.</p>
      </Dialog>
    );

  const apply = async (answers: readonly SeenColor[]): Promise<void> => {
    const r = await engineRequest<unknown>(
      services,
      'output.color_order.apply',
      { controller, port, answers },
      'Apply colour order',
    );
    if (r !== null) {
      dispatch({ t: 'applied' });
      patchDataFor(services).refresh();
      void engineRequest(services, 'output.wire_byte', { controller, port, byte: 0, on: false }, 'Stop channel', {
        quiet: true,
      });
    }
  };

  const title = `Colour order · ${c.name} ${portLabel(port)}`;
  const current = colorOrderText(p.color_order) ?? effectiveOrder(p);
  let body: ReactNode;
  let footer: ReactNode;
  switch (state.step) {
    case 'idle':
      body = (
        <>
          <p className={css.hint}>
            The wizard lights one colour channel of the first pixels on {portLabel(port)} at a time, at full level.
            Tell it what you see; it works out the wire order. The port currently sends{' '}
            <span className={css.monoText}>{spacedOrder(current)}</span>.
          </p>
          <p className={css.muted}>
            {channels === 4 ? 'Four channels (RGBW pixels).' : 'Three channels (RGB pixels).'}
          </p>
        </>
      );
      footer = (
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            onClick={() => {
              dispatch({ t: 'start', bytes: channels });
            }}
          >
            Start
          </Button>
        </>
      );
      break;
    case 'asking':
      body = (
        <>
          <ol className={css.wizardSteps} aria-label="Channels">
            {Array.from({ length: state.bytes }, (_, k) => (
              <li
                key={k}
                className={css.wizardStep}
                data-state={k < state.byte ? 'done' : k === state.byte ? 'current' : 'todo'}
                aria-current={k === state.byte ? 'step' : undefined}
              >
                {k + 1}
              </li>
            ))}
          </ol>
          <p className={css.hint} aria-live="polite">
            Channel {state.byte + 1} of {state.bytes} is lit. What colour do the first pixels show?
          </p>
          <div className={css.answerGrid} role="group" aria-label="What do you see?">
            {ANSWERS.filter((a) => a.seen !== 'white' || state.bytes === 4).map((a) => (
              <Button
                key={a.seen}
                onClick={() => {
                  dispatch({ t: 'answer', seen: a.seen });
                }}
              >
                <span className={`${css.answerSwatch} ${css.answerColor[a.seen]}`} aria-hidden /> {a.label}
              </Button>
            ))}
          </div>
        </>
      );
      footer = <Button onClick={onClose}>Cancel</Button>;
      break;
    case 'invalid':
      body = (
        <p className={css.error} role="alert">
          {state.reason}
        </p>
      );
      footer = (
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            onClick={() => {
              dispatch({ t: 'restart' });
            }}
          >
            Restart
          </Button>
        </>
      );
      break;
    case 'ready':
      body = (
        <>
          <p className={css.hint}>The pixels on {portLabel(port)} expect</p>
          <p className={css.bigOrder} aria-label={`Wire order ${spacedOrder(state.order)}`}>
            {state.order}
          </p>
        </>
      );
      footer = (
        <>
          <Button
            onClick={() => {
              dispatch({ t: 'restart' });
            }}
          >
            Restart
          </Button>
          <Button
            onClick={() => {
              void apply(state.answers);
            }}
          >
            Apply {state.order}
          </Button>
        </>
      );
      break;
    case 'applied':
      body = (
        <p className={css.hint} role="status">
          {portLabel(port)} now sends <span className={css.monoText}>{spacedOrder(state.order)}</span>. Undo restores
          the previous order.
        </p>
      );
      footer = <Button onClick={onClose}>Done</Button>;
      break;
  }
  return (
    <Dialog title={title} onClose={onClose} footer={footer}>
      {body}
    </Dialog>
  );
}
