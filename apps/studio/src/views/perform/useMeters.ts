/**
 * Meters hook (07 §13.2): subscribes to the `meters` topic (M1d dependency)
 * and exposes levels by strip path with peak hold (1.5 s) and decay; updates
 * via rAF-coalesced external store so strips re-render at most once a frame.
 *
 * Owner: design agent.
 */

import { type MeterLevels } from '@/model';

export interface MetersState {
  readonly available: boolean;
  readonly level: (path: string) => MeterLevels | null;
  readonly masterPre: MeterLevels | null;
  readonly masterPost: MeterLevels | null;
}

export function useMeters(): MetersState {
  throw new Error('owner: design agent');
}
