/**
 * Power panel (07 §11.6): the PSUs of the power model (04 §6) with their live
 * meters (`meters` topic, `MeterBlock.power`): estimated amps against the
 * rating (bar with the derate line), watts, the limiting indicator (glowing
 * amber while the limiter reduces the PSU's output) and the smallest gain
 * this second. Estimate-only PSUs (disabled) are measured, never limited.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

import { StatusChip } from '@/design';
import { type PowerState, type PsuDoc, psuBudgetA, type PsuMeterView, usePower } from '@/shell';

import * as css from './output.css';

/** One row of the panel: a PSU of the model, its meter (null before the first one) and issue. */
export interface PsuRow {
  readonly id: string;
  readonly name: string;
  readonly psu: PsuDoc | null;
  readonly meter: PsuMeterView | null;
  /** Sustained limiting (`power_limiting` health issue). */
  readonly sustained: boolean;
  /** Zones on this PSU. */
  readonly zones: number;
}

/** The panel's rows: the model's PSUs in document order, then metered PSUs the model lacks. */
export function psuRows(p: PowerState): PsuRow[] {
  const byId = new Map(p.meters.map((m) => [m.psu, m]));
  const rows: PsuRow[] = p.model.psus.map((psu) => ({
    id: psu.id,
    name: psu.name,
    psu,
    meter: byId.get(psu.id) ?? null,
    sustained: p.issues.has(psu.id),
    zones: p.model.zones.filter((z) => z.psu === psu.id).length,
  }));
  for (const m of p.meters) {
    if (!rows.some((r) => r.id === m.psu))
      rows.push({ id: m.psu, name: m.psu, psu: null, meter: m, sustained: p.issues.has(m.psu), zones: 0 });
  }
  return rows;
}

function fmt(x: number, digits = 1): string {
  return x.toFixed(digits);
}

function PsuLoad({ row }: { readonly row: PsuRow }) {
  const rated = row.psu !== null && row.psu.rated_a > 0 ? row.psu.rated_a : 0;
  const budget = row.psu === null ? 0 : psuBudgetA(row.psu);
  const est = row.meter?.estA ?? 0;
  const pct = rated > 0 ? Math.min(1, est / rated) : 0;
  const tone = row.meter === null ? 'idle' : row.meter.limiting || row.sustained ? 'warn' : 'ok';
  return (
    <div
      className={css.powerBar}
      role="meter"
      aria-label={`${row.name} load`}
      aria-valuemin={0}
      aria-valuemax={rated > 0 ? rated : 1}
      aria-valuenow={est}
      aria-valuetext={rated > 0 ? `${fmt(est)} of ${fmt(rated)} A` : `${fmt(est)} A`}
    >
      <span className={css.powerFill[tone]} style={{ width: `${(pct * 100).toFixed(1)}%` }} />
      {rated > 0 && budget > 0 && budget < rated && (
        <span className={css.powerDerate} style={{ left: `${((budget / rated) * 100).toFixed(1)}%` }} />
      )}
    </div>
  );
}

export function PowerPanel(): ReactNode {
  const power = usePower();
  const rows = psuRows(power);
  if (rows.length === 0)
    return (
      <p className={css.hint}>
        No power supplies are modelled. Add PSUs and injection zones to the stage's power model to estimate the current
        and limit it per supply.
      </p>
    );
  return (
    <table className={css.table} aria-label="Power supplies">
      <thead>
        <tr>
          <th className={css.th}>Supply</th>
          <th className={css.th}>Load</th>
          <th className={css.th}>Estimated</th>
          <th className={css.th}>Watts</th>
          <th className={css.th}>Min gain (1 s)</th>
          <th className={css.th}>State</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => {
          const m = r.meter;
          const budget = r.psu === null ? 0 : psuBudgetA(r.psu);
          const estimateOnly = r.psu !== null && !r.psu.enabled;
          const state = r.sustained
            ? { state: 'warn' as const, label: 'Sustained limiting', lit: m?.limiting === true }
            : m?.limiting === true
              ? { state: 'warn' as const, label: 'Limiting', lit: true }
              : estimateOnly
                ? { state: 'info' as const, label: 'Estimate only', lit: false }
                : m === null
                  ? { state: 'ghost' as const, label: power.available ? 'No reading' : 'No meters', lit: false }
                  : { state: 'ok' as const, label: 'OK', lit: false };
          return (
            <tr key={r.id} className={css.tr} data-psu={r.id}>
              <td className={css.td}>
                {r.name}
                <span className={css.reasons}>
                  {r.psu === null
                    ? 'Not in the power model'
                    : `${fmt(r.psu.voltage_v, 0)} V · ${fmt(r.psu.rated_a)} A rated${budget > 0 && budget < r.psu.rated_a ? ` · ${fmt(budget)} A usable` : ''} · ${String(r.zones)} zone${r.zones === 1 ? '' : 's'}`}
                </span>
              </td>
              <td className={css.td}>
                <PsuLoad row={r} />
              </td>
              <td className={css.monoCell}>
                {m === null ? '—' : m.limiting ? `${fmt(m.estA)} → ${fmt(m.outA)} A` : `${fmt(m.estA)} A`}
              </td>
              <td className={css.monoCell}>{m === null ? '—' : `${fmt(m.estW, 0)} W`}</td>
              <td className={css.monoCell}>{m === null ? '—' : `${String(Math.round(m.minGain1s * 100))}%`}</td>
              <td className={css.td}>
                <StatusChip state={state.state} label={state.label} lit={state.lit} />
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}
