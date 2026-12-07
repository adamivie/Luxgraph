/**
 * Address readout bar (09 C.4): prop › node → controller › port › pixel →
 * universe.channel (`patch.lookup`) for the hovered or clicked pixel.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface AddressReadoutProps {
  readonly emitter: number | null;
  readonly pixel: number | null;
}

export function AddressReadout(_props: AddressReadoutProps): ReactNode {
  throw new Error('owner: patch agent');
}
