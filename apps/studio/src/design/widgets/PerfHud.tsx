/**
 * In-app perf HUD (07 §23.5, `Ctrl+Shift+P`): UI fps, main-thread p95, long
 * tasks, viewport fps/GPU ms, stream rates/drops, RTT, heap — a compact
 * floating glass card fed by a sampling source (rAF + PerformanceObserver +
 * viewport stats). Also the data source the perf e2e reads.
 *
 * Owner: design agent.
 */

import { type ReactNode } from 'react';

export interface PerfSample {
  readonly uiFps: number;
  readonly mainP95Ms: number;
  readonly longTasks: number;
  readonly viewportFps: number | null;
  readonly viewportGpuMs: number | null;
  readonly streamHz: number | null;
  readonly streamDrops: number;
  readonly rttMs: number | null;
  readonly heapMb: number | null;
}

export interface PerfHudProps {
  readonly subscribe: (listener: (sample: PerfSample) => void) => () => void;
  readonly onClose: () => void;
}

export function PerfHud(_props: PerfHudProps): ReactNode {
  throw new Error('owner: design agent');
}
