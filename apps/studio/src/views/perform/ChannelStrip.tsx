/**
 * Channel strip (07 §13.2): name, meter, fader (0–100%, no cap), mute,
 * solo, blend mode, insert rack, sends.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface ChannelStripProps {
  readonly track: string;
}

export function ChannelStrip(_props: ChannelStripProps): ReactNode {
  throw new Error('owner: design agent');
}
