/**
 * Bus strip (07 §13.2): bus fader, meter, inserts.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface BusStripProps {
  readonly bus: string;
}

export function BusStrip(_props: BusStripProps): ReactNode {
  throw new Error('owner: design agent');
}
