/**
 * Guardrails (09 C.5): the patch problems the engine raises (S0806 universe
 * overlap, S0807 pinned start overlapping, S0808 split pixel the controller
 * cannot take, S0809 port over capacity), each with its one-click fixes in
 * the engine's button order. A fix is applied by `patch.fix` as one undo
 * entry; its commands are previewed under the button.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useState } from 'react';

import { Button, type StateColor, StatusChip } from '@/design';
import { type GuardrailInfo, type PatchFixInfo, type Severity } from '@/gen/proto';
import { useServices } from '@/shell';

import { engineRequest } from './outputContext';
import * as css from './output.css';
import { patchDataFor, usePatchData } from './usePatchData';

const SEVERITY: Readonly<Record<Severity, { readonly state: StateColor; readonly label: string }>> = {
  Error: { state: 'error', label: 'Error' },
  Warning: { state: 'warn', label: 'Warning' },
  Info: { state: 'info', label: 'Info' },
};

function rec(v: unknown): Record<string, unknown> | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

/** One line per command of a fix, for the preview ("set_start_address port 2 run 1 → auto"). */
export function describeFixCommand(cmd: unknown): string {
  const c = rec(cmd);
  const args = rec(c?.['args']) ?? c;
  if (args === null) return 'change';
  if (c?.['kind'] === 'set' || 'path' in args) {
    const path = typeof args['path'] === 'string' ? args['path'] : '';
    return `set ${path.replace(/^\/stage\//, '')} → ${JSON.stringify(args['value'] ?? null)}`;
  }
  const op = typeof args['op'] === 'string' ? args['op'].replace(/_/g, ' ') : 'change';
  const run = rec(args['run']) ?? rec(args['from']);
  const to = rec(args['to']);
  const where =
    run === null
      ? ''
      : ` port ${String(Number(run['port']) + 1)} run ${String(Number(run['index']) + 1)}${
          to === null ? '' : ` → port ${String(Number(to['port']) + 1)}`
        }`;
  const start = rec(args['start']);
  const s =
    start === null
      ? ''
      : start['kind'] === 'auto'
        ? ' → auto'
        : ` → U${String(Number(start['universe']))}.${String(Number(start['channel'] ?? 1))}`;
  return `${op}${where}${s}`;
}

/**
 * Where a guardrail points, as the UI names it (M1c A2 W9): "Roofline sACN · Port 1 · Run 1"
 * for `/stage/controllers/<id>/ports/<p>/runs/<r>`, ports and runs counted from 1 like the
 * port strips and the engine's message. Other targets keep their path without the `/stage/`.
 */
export function guardrailTargetLabel(
  target: string,
  controllers: readonly { readonly controller: { readonly id: string; readonly name: string } }[],
): string {
  const m = /^\/?(?:stage\/)?controllers\/([^/]+)(?:\/ports\/(\d+)(?:\/runs\/(\d+))?)?/.exec(target);
  if (m === null) return target.replace(/^\/?stage\//, '');
  const [, id = '', port, run] = m;
  const name = controllers.find((c) => c.controller.id === id)?.controller.name ?? id;
  const parts = [name];
  if (port !== undefined) parts.push(`Port ${String(Number(port) + 1)}`);
  if (run !== undefined) parts.push(`Run ${String(Number(run) + 1)}`);
  return parts.join(' · ');
}

function FixButton({
  g,
  fix,
  index,
}: {
  readonly g: GuardrailInfo;
  readonly fix: PatchFixInfo;
  readonly index: number;
}) {
  const services = useServices();
  const [busy, setBusy] = useState(false);
  const apply = async (): Promise<void> => {
    setBusy(true);
    const r = await engineRequest<unknown>(
      services,
      'patch.fix',
      { code: g.diagnostic.code, target: g.diagnostic.target ?? null, fix: index },
      fix.label,
    );
    setBusy(false);
    if (r !== null) patchDataFor(services).refresh();
  };
  return (
    <div className={css.fixItem}>
      <Button
        size="compact"
        disabled={busy}
        aria-label={`${fix.label} (${g.diagnostic.code})`}
        onClick={() => {
          void apply();
        }}
      >
        {fix.label}
      </Button>
      <ul className={css.preview} aria-label={`${fix.label} changes`}>
        {fix.commands.map((c, i) => (
          <li key={i}>{describeFixCommand(c)}</li>
        ))}
      </ul>
    </div>
  );
}

export function GuardrailsPanel(): ReactNode {
  const data = usePatchData();
  const list = data.guardrails?.guardrails ?? [];
  if (data.status === 'unavailable' && data.guardrails === null)
    return <p className={css.hint}>Guardrails appear when the engine answers patch.guardrails.</p>;
  if (list.length === 0)
    return (
      <p className={css.hint}>
        No patch problems: no overlapping universes, pinned starts fit, every port is within capacity.
      </p>
    );
  return (
    <ul className={css.cards} aria-label="Guardrails">
      {list.map((g, i) => {
        const sev = SEVERITY[g.diagnostic.severity];
        return (
          <li key={`${g.diagnostic.code}-${g.diagnostic.target ?? ''}-${String(i)}`} className={css.card}>
            <div className={css.cardHead}>
              <StatusChip state={sev.state} label={sev.label} value={g.diagnostic.code} />
              {g.diagnostic.target !== null && g.diagnostic.target !== undefined && (
                <span className={css.cardTarget} title={g.diagnostic.target}>
                  {guardrailTargetLabel(g.diagnostic.target, data.controllers)}
                </span>
              )}
            </div>
            <p className={css.cardMessage}>{g.diagnostic.message}</p>
            {g.fixes.length > 0 && (
              <div className={css.fixList}>
                {g.fixes.map((f, k) => (
                  <FixButton key={f.label} g={g} fix={f} index={k} />
                ))}
              </div>
            )}
          </li>
        );
      })}
    </ul>
  );
}
