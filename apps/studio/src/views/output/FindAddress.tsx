/**
 * Find address (09 C.4): "U12.301" / "ctl:port:pixel" input →
 * `patch.find` → highlight the pixel on stage and show the readout.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface FindAddressProps {
  readonly onFound?: (emitter: number, pixel: number) => void;
}

export function FindAddress(_props: FindAddressProps): ReactNode {
  throw new Error('owner: patch agent');
}
