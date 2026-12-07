/**
 * Port inspector (09 C.3): start address, alignment, split pixels, colour
 * order (with the colour order wizard), gamma/brightness fields shown as
 * the controller reports them (no caps added by LuxGraph), null pixels,
 * run list.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';
import { type SelRef } from '@/shell';

export interface PortInspectorProps {
  readonly selection: SelRef;
}

export function PortInspector(_props: PortInspectorProps): ReactNode {
  throw new Error('owner: patch agent');
}
