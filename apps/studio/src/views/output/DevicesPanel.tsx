/**
 * Devices panel (07 §12.1, 09 C.1): configured controllers with live health
 * (`devices` topic), discovered-but-unconfigured devices ("Adopt"),
 * identify (100%), arm/disarm, transport summary and errors.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export function DevicesPanel(): ReactNode {
  throw new Error('owner: patch agent');
}
