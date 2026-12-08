import { type ReactNode, useEffect, useState } from 'react';

import { STATE_GLYPHS } from '../glyphs';
import { type StateColor } from '../tokens';
import * as css from './perfHud.css';
import { cx } from './types';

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
  /** First sample to show before the source publishes (design page, goldens). */
  readonly initial?: PerfSample;
  readonly className?: string;
}

/** §23.1 frame budget (16.7 ms at 60 Hz) and the M1c targets (UI 60 fps, viewport ≥ 50 fps, p95 ≤ 12 ms). */
const BUDGET = { uiFps: 58, viewportFps: 50, mainP95Ms: 12, hardP95Ms: 16.7 } as const;

interface Row {
  readonly key: string;
  readonly label: string;
  readonly value: string;
  readonly state: StateColor;
}

const fixed = (v: number | null, digits: number, unit: string): string =>
  v === null || !Number.isFinite(v) ? '—' : `${v.toFixed(digits)} ${unit}`;

/** HUD rows with their budget state (ok / warn / error), state shown by glyph and colour. */
export function perfRows(s: PerfSample): readonly Row[] {
  const fpsState = (v: number, target: number): StateColor =>
    v >= target ? 'ok' : v >= target * 0.75 ? 'warn' : 'error';
  return [
    { key: 'ui', label: 'UI', value: fixed(s.uiFps, 0, 'fps'), state: fpsState(s.uiFps, BUDGET.uiFps) },
    {
      key: 'p95',
      label: 'Main p95',
      value: fixed(s.mainP95Ms, 1, 'ms'),
      state: s.mainP95Ms <= BUDGET.mainP95Ms ? 'ok' : s.mainP95Ms <= BUDGET.hardP95Ms ? 'warn' : 'error',
    },
    { key: 'long', label: 'Long tasks', value: String(s.longTasks), state: s.longTasks === 0 ? 'ok' : 'warn' },
    {
      key: 'vp',
      label: 'Viewport',
      value: fixed(s.viewportFps, 0, 'fps'),
      state: s.viewportFps === null ? 'info' : fpsState(s.viewportFps, BUDGET.viewportFps),
    },
    { key: 'gpu', label: 'GPU', value: fixed(s.viewportGpuMs, 1, 'ms'), state: 'info' },
    { key: 'stream', label: 'Stream', value: fixed(s.streamHz, 0, 'Hz'), state: 'info' },
    { key: 'drops', label: 'Drops', value: String(s.streamDrops), state: s.streamDrops === 0 ? 'ok' : 'warn' },
    { key: 'rtt', label: 'RTT', value: fixed(s.rttMs, 0, 'ms'), state: 'info' },
    { key: 'heap', label: 'Heap', value: fixed(s.heapMb, 0, 'MB'), state: 'info' },
  ];
}

/**
 * In-app perf HUD (07 §23.5, `Ctrl+Shift+P`): UI fps, main-thread p95, long
 * tasks, viewport fps / GPU ms, stream rate / drops, RTT and heap in a compact
 * floating glass card, fed by a sampling source (`createPerfMonitor`). Budget
 * states carry a glyph as well as a colour (07 §22.1). Escape or the close
 * button dismisses it.
 */
export function PerfHud({ subscribe, onClose, initial, className }: PerfHudProps): ReactNode {
  const [sample, setSample] = useState<PerfSample | null>(initial ?? null);
  useEffect(() => subscribe(setSample), [subscribe]);
  return (
    <section
      className={cx(css.hud, className)}
      aria-label="Performance"
      data-elevation="floating"
      data-testid="perf-hud"
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.stopPropagation();
          onClose();
        }
      }}
    >
      <header className={css.header}>
        <h2 className={css.title}>Performance</h2>
        <button type="button" className={css.close} aria-label="Close performance HUD" onClick={onClose}>
          ✕
        </button>
      </header>
      {sample === null ? (
        <p className={css.waiting}>Measuring…</p>
      ) : (
        <dl className={css.rows} aria-live="off">
          {perfRows(sample).map((r) => (
            <div key={r.key} className={css.row} data-state={r.state} data-metric={r.key}>
              <dt className={css.label}>{r.label}</dt>
              <dd className={css.value}>
                {r.state !== 'info' && (
                  <span className={css.glyph} aria-label={r.state}>
                    {STATE_GLYPHS[r.state]}
                  </span>
                )}
                {r.value}
              </dd>
            </div>
          ))}
        </dl>
      )}
    </section>
  );
}
