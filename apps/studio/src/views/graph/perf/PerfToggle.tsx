/**
 * The graph toolbar "perf" chip (07 §8.8 R9): toggles the per-node overlay
 * (also `P`); its LED glows while the overlay is on. Disabled, with the
 * reason, when the engine has no `telemetry.frames.v1`.
 *
 * Owner: nodeeditor (M1c-C1).
 */

import { type ReactElement } from 'react';

import { Toggle, tokens } from '@/design';
import { useServices } from '@/shell';

import { formatNs } from './perfModel';
import { perfHubFor, usePerfState } from './perfStore';

export const PERF_UNAVAILABLE_REASON = 'Per-node timing needs an engine with telemetry.frames.v1';

export function PerfToggle(): ReactElement {
  const services = useServices();
  const state = usePerfState();
  const { view } = state;
  const title = !state.available
    ? PERF_UNAVAILABLE_REASON
    : state.enabled
      ? view.idle
        ? 'Perf overlay on: this graph is not running (nothing to time) (P)'
        : `Perf overlay on: cost per node against the ${formatNs(view.frameBudgetNs)} frame budget (P)`
      : 'Show the cost of each node (P)';
  return (
    <Toggle
      size="compact"
      pressed={state.enabled && state.available}
      disabled={!state.available}
      color={tokens.color.state.ok}
      title={title}
      aria-keyshortcuts="P"
      data-perf-toggle=""
      onPressedChange={(on) => {
        perfHubFor(services).setEnabled(on);
      }}
    >
      Perf
    </Toggle>
  );
}
