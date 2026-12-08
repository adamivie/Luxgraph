/**
 * Click-to-address readout (09 C.4): for a picked table pixel, asks the
 * engine (`patch.lookup`, latest wins, 80 ms settle while the pointer moves)
 * and shows "Garage matrix · pixel 137 of 512 · column 9, row 5 → Falcon F16
 * · port 3 · U3 ch 409–411 · wire order G R B". Mounted by Output mode and
 * available to the Stage viewport.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useEffect, useState } from 'react';

import { useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import { lookupPixel } from './address';
import * as css from './output.css';

export interface AddressReadoutProps {
  /** LXPG emitter of the pixel (context only; the pixel index is absolute). */
  readonly emitter: number | null;
  /** PixelTable index, or null for nothing picked. */
  readonly pixel: number | null;
}

const SETTLE_MS = 80;

export function AddressReadout({ emitter, pixel }: AddressReadoutProps): ReactNode {
  const services = useServices();
  const doc = useStageDoc();
  const [text, setText] = useState<{ readonly pixel: number; readonly text: string } | null>(null);
  useEffect(() => {
    if (pixel === null) return;
    let live = true;
    const t = setTimeout(() => {
      void lookupPixel(services, doc, pixel).then((r) => {
        if (!live) return;
        if (r.kind === 'addr' || r.kind === 'unpatched') setText({ pixel, text: r.text });
        else if (r.kind === 'failed') setText({ pixel, text: 'The engine could not look up this address.' });
      });
    }, SETTLE_MS);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [services, doc, pixel]);
  if (pixel === null) return null;
  const shown = text?.pixel === pixel ? text.text : `Looking up pixel ${String(pixel)}…`;
  return (
    <output className={css.readout} aria-live="polite" data-emitter={emitter ?? undefined}>
      {shown}
    </output>
  );
}
