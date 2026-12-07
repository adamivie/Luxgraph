/**
 * Test pattern menu (07 §12.3): pattern, target (all / controller / port /
 * prop), colour, speed; level defaults to 100%.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';
import { type TestTarget } from './outputStore';

export interface TestPatternMenuProps {
  readonly target?: TestTarget;
}

export function TestPatternMenu(_props: TestPatternMenuProps): ReactNode {
  throw new Error('owner: patch agent');
}
