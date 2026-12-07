/**
 * Output mode (07 §12, 09 §C): devices panel (discovered + configured),
 * port strips, universe map, guardrails, the active-tests chip and the
 * blackout / freeze / dim / test pattern toolbar; click-to-address and
 * find-address readouts. No brightness or strobe caps: test and identify
 * patterns default to 100%.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export function OutputMode(): ReactNode {
  throw new Error('owner: patch agent');
}
