/**
 * Port strips (09 C.2): one strip per port, runs as segments in wire order
 * (gaps, null pixels, overflow in red), drag a prop from the props list onto
 * a strip to patch, drag segments to reorder, right-click to unpatch;
 * per-run status from `patch.summary {detail}`.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface PortStripsProps {
  readonly controller: string;
}

export function PortStrips(_props: PortStripsProps): ReactNode {
  throw new Error('owner: patch agent');
}
