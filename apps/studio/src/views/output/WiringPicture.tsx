/**
 * Wiring picture (09 C.4): a small schematic of a matrix prop's start
 * corner, orientation and winding, used by the prop and port inspectors.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface WiringPictureProps {
  readonly prop: string;
  readonly size?: 'small' | 'large';
}

export function WiringPicture(_props: WiringPictureProps): ReactNode {
  throw new Error('owner: patch agent');
}
