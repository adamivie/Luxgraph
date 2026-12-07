/**
 * Universe map (09 C.5): rows per universe with occupied channel spans per
 * run, conflicts and overlaps highlighted, click a span to select the run.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

export interface UniverseMapProps {
  readonly controller?: string;
}

export function UniverseMap(_props: UniverseMapProps): ReactNode {
  throw new Error('owner: patch agent');
}
