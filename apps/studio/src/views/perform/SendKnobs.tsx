/**
 * Send knobs (07 §13.2): per-bus send level with pre/post tap.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface SendKnobsProps {
  readonly track: string;
}

export function SendKnobs(_props: SendKnobsProps): ReactNode {
  throw new Error('owner: design agent');
}
