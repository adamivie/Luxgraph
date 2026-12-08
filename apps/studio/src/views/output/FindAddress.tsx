/**
 * Find address (09 C.4): type `U12.301`, `12.301` or `byte 1231` (the
 * selected DDP controller) and the engine answers which prop, pixel and colour
 * component sit there (`patch.find`); the answer goes to the readout bar and
 * `onFound` (Output lights the pixel through walk).
 *
 * Owner: patch agent.
 */

import { type ReactNode, useId, useState } from 'react';

import { Button } from '@/design';
import { controllerProtocol, parseFindQuery } from '@/model';
import { useServices } from '@/shell';

import { useStageDoc, viewportBusFor } from '../stage/stageContext';
import { findAddress } from './address';
import { useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';

export interface FindAddressProps {
  /** Called with the found pixel's prop emitter index (-1 when unknown) and table pixel. */
  readonly onFound?: (emitter: number, pixel: number) => void;
}

export function FindAddress({ onFound }: FindAddressProps): ReactNode {
  const services = useServices();
  const doc = useStageDoc();
  const output = useOutputStoreApi();
  const query = useOutputUi((s) => s.find);
  const selected = useOutputUi((s) => s.controller);
  const [error, setError] = useState<string | null>(null);
  const errId = useId();
  const byteController =
    selected !== null &&
    doc.controllers[selected] !== undefined &&
    controllerProtocol(doc.controllers[selected]) === 'ddp'
      ? selected
      : null;
  const submit = (): void => {
    const parsed = parseFindQuery(query, byteController);
    if (!parsed.ok) {
      setError(parsed.error);
      return;
    }
    setError(null);
    void findAddress(services, doc, parsed.query).then((r) => {
      if (r.kind === 'found') {
        output.getState().setReadout({ text: r.text, tone: 'info' });
        const pixel = r.result.pixel ?? null;
        if (pixel !== null) {
          const prop = r.result.prop ?? null;
          const emitter = prop === null ? undefined : viewportBusFor(services).get().emitterOfProp.get(prop);
          onFound?.(emitter ?? -1, pixel);
          if (prop !== null && r.node !== null) output.getState().setWalk({ prop, node: r.node });
        }
      } else if (r.kind === 'unused') {
        output.getState().setReadout({ text: r.text, tone: 'warn' });
      }
    });
  };
  return (
    <form
      className={css.findForm}
      role="search"
      aria-label="Find address"
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <label className={css.srOnly} htmlFor={`${errId}-in`}>
        Find address
      </label>
      <input
        id={`${errId}-in`}
        className={css.findInput}
        value={query}
        placeholder={byteController === null ? 'U12.301' : 'U12.301 or byte 1231'}
        aria-invalid={error !== null || undefined}
        aria-describedby={error === null ? undefined : errId}
        data-output-find
        onChange={(e) => {
          output.getState().setFind(e.target.value);
          setError(null);
        }}
      />
      <Button size="compact" onClick={submit}>
        Find
      </Button>
      {error !== null && (
        <span id={errId} className={css.error} role="alert">
          {error}
        </span>
      )}
    </form>
  );
}
