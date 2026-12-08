/**
 * Perform document edits (07 §4.5, §13.2):
 *
 * - `submitMixer`: structural mixer commands (`Command::Mixer`) as one
 *   transaction with an undo label; failures become toasts.
 * - `useDocGesture`: a continuous control bound to a document-only value
 *   (bus strip, send amount, insert mix — fields with no live parameter).
 *   The gesture previews locally and commits one `Set` on release, so a drag
 *   is one undo entry and never floods the engine; cancel restores the
 *   document value.
 *
 * Owner: design agent.
 */

import { useMemo, useRef, useState } from 'react';

import { type MixerCommand, mixerCommand } from '@/model';
import { type DocPath } from '@/net';
import { reportFailure, type ShellServices, submitSet, useServices } from '@/shell';

export async function submitMixer(
  services: ShellServices,
  commands: readonly MixerCommand[],
  label: string,
): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'edit:offline' });
    return false;
  }
  try {
    await sync.submit({ commands: commands.map(mixerCommand), label });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return false;
  }
}

export interface DocGesture {
  readonly value: number;
  readonly onGestureStart: () => void;
  readonly onChange: (value: number) => void;
  readonly onGestureEnd: (committed: boolean) => void;
}

/** Local-preview gesture on a document value; one `Set` of `path` on a committed release. */
export function useDocGesture(path: DocPath, docValue: number, label: string): DocGesture {
  const services = useServices();
  const [preview, setPreview] = useState<number | null>(null);
  const latest = useRef<number | null>(null);
  const value = preview ?? docValue;

  return useMemo<DocGesture>(
    () => ({
      value,
      onGestureStart: () => {
        latest.current = docValue;
        setPreview(docValue);
      },
      onChange: (v) => {
        latest.current = v;
        setPreview(v);
      },
      onGestureEnd: (committed) => {
        const final = latest.current;
        latest.current = null;
        if (committed && final !== null && final !== docValue) {
          // Keep the preview until the prediction lands, then hand back to the document.
          void submitSet(services, path, final, label).finally(() => {
            setPreview(null);
          });
          return;
        }
        setPreview(null);
      },
    }),
    [services, path, docValue, label, value],
  );
}
