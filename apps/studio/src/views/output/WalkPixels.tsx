/**
 * Walk pixels (09 C.6): steps a `single_node` test pattern along a run at
 * 100% with prev/next/auto, synced with the wiring overlay scrubber.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface WalkPixelsProps {
  readonly prop: string;
}

export function WalkPixels(_props: WalkPixelsProps): ReactNode {
  throw new Error('owner: patch agent');
}
