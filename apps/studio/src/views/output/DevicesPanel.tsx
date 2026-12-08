/**
 * Devices panel (07 §12, 09 C.5 device health): every configured controller
 * with protocol, endpoint, port count, live health from the `devices` topic
 * (state, fps, reasons), its output switch and Identify. Selecting a row
 * selects the controller in Output and in the shell inspector.
 *
 * Owner: patch agent.
 */

import { type ReactNode } from 'react';

import { Button, type StateColor, StatusChip, Toggle } from '@/design';
import { type DeviceHealthInfo, type DeviceHealthState } from '@/gen/proto';
import { type Controller, controllerEndpoint, escSeg, controllerProtocol, PROTOCOL_LABELS, stageSet } from '@/model';
import { useContextMenu, useServices, useShellUi } from '@/shell';

import { applyPatch, engineRequest, useOutputStoreApi, useOutputUi } from './outputContext';
import * as css from './output.css';
import { reasonText, usePatchData } from './usePatchData';

/** Chip colour + label of a device health state (04 §12.2). */
export function healthChip(
  state: DeviceHealthState | null,
  enabled: boolean,
): { readonly state: StateColor; readonly label: string } {
  if (!enabled) return { state: 'ghost', label: 'Disabled' };
  switch (state) {
    case null:
    case 'Unknown':
      return { state: 'info', label: 'No report' };
    case 'Online':
      return { state: 'ok', label: 'Online' };
    case 'SendOnly':
      return { state: 'ok', label: 'Sending' };
    case 'Degraded':
      return { state: 'warn', label: 'Degraded' };
    case 'Stale':
      return { state: 'warn', label: 'Stale' };
    case 'Offline':
      return { state: 'error', label: 'Offline' };
    case 'Disabled':
      return { state: 'ghost', label: 'Disabled' };
  }
}

/** Healthy = confirmed by the device or sending without errors (M1 protocols never reply). */
export function isSending(c: Controller, h: DeviceHealthInfo | null): boolean {
  return c.enabled && (h?.state === 'Online' || h?.state === 'SendOnly');
}

/** Toggles a controller's output (one undo entry). */
export function setControllerEnabled(services: ReturnType<typeof useServices>, c: Controller, on: boolean): void {
  const path = `/stage/controllers/${escSeg(c.id)}/enabled`;
  void applyPatch(services, {
    label: `${on ? 'Enable' : 'Disable'} ${c.name}`,
    commands: [stageSet(path, on)],
    predict: (draft) => {
      const d = draft as { stage?: { controllers?: Record<string, { enabled?: boolean }> } };
      const ctl = d.stage?.controllers?.[c.id];
      if (ctl !== undefined) ctl.enabled = on;
    },
  });
}

/** Identify (09 C.5): the controller's ports chase so it can be found on the truss; full level, 10 s. */
export function identifyController(services: ReturnType<typeof useServices>, c: Controller, port?: number): void {
  void engineRequest(
    services,
    'output.identify',
    { controller: c.id, ...(port === undefined ? {} : { port }), on: true, duration_s: 10 },
    `Identify ${c.name}`,
  );
}

function ControllerRow({
  c,
  health,
  selected,
}: {
  readonly c: Controller;
  readonly health: DeviceHealthInfo | null;
  readonly selected: boolean;
}) {
  const services = useServices();
  const output = useOutputStoreApi();
  const chip = healthChip(health?.state ?? null, c.enabled);
  const select = (): void => {
    output.getState().selectController(c.id);
    services.ui.getState().select({ k: 'controller', id: c.id });
  };
  const toggle = (on: boolean): void => {
    setControllerEnabled(services, c, on);
  };
  const menu = useContextMenu(`${c.name} controller`, () => [
    {
      label: c.enabled ? 'Disable output' : 'Enable output',
      onSelect: () => {
        toggle(!c.enabled);
      },
    },
    {
      label: 'Identify',
      onSelect: () => {
        identifyController(services, c);
      },
      disabled: !c.enabled,
    },
    { label: 'Show in inspector', onSelect: select },
    {
      label: 'Add like this…',
      onSelect: () => {
        output.getState().setAddSheet({ k: 'adopt', from: c.id });
      },
    },
  ]);
  const detail = (health?.reasons ?? []).map(reasonText).join(', ');
  const protocol = PROTOCOL_LABELS[controllerProtocol(c)];
  return (
    <tr className={css.tr} data-selected={selected || undefined} data-focus-key={`controller:${c.id}`} {...menu}>
      <td className={css.td}>
        <button
          type="button"
          className={css.rowButton}
          onClick={select}
          aria-label={`Select controller ${c.name}`}
          aria-pressed={selected}
        >
          {c.name}
        </button>
      </td>
      <td className={css.td}>
        <span className={css.monoCell}>{protocol}</span>
      </td>
      <td className={css.td}>
        <span className={css.monoCell}>{controllerEndpoint(c)}</span>
      </td>
      <td className={css.td}>{c.ports.length}</td>
      <td className={css.td}>
        <StatusChip
          state={chip.state}
          label={chip.label}
          lit={chip.state === 'ok'}
          {...(health?.fps === null || health?.fps === undefined || !c.enabled
            ? {}
            : { value: `${String(Math.round(health.fps))} fps` })}
        />
        {detail !== '' && <span className={css.reasons}>{detail}</span>}
      </td>
      <td className={css.td}>
        <Toggle
          size="compact"
          pressed={c.enabled}
          onPressedChange={toggle}
          aria-label={`Output enabled: ${c.name}`}
          indicator="led"
        >
          {/* LED only: the state is aria-pressed, and a visible word would not match the name. */}
        </Toggle>
      </td>
      <td className={css.td}>
        <span className={css.toolGroup}>
          <Button
            size="compact"
            disabled={!c.enabled}
            aria-label={`Identify ${c.name}`}
            onClick={() => {
              identifyController(services, c);
            }}
          >
            Identify
          </Button>
          <Button
            size="compact"
            aria-label={`Add a controller like ${c.name}`}
            title="Add like this…: same protocol settings and ports, a new address"
            onClick={() => {
              output.getState().setAddSheet({ k: 'adopt', from: c.id });
            }}
          >
            Add like this…
          </Button>
        </span>
      </td>
    </tr>
  );
}

export function DevicesPanel(): ReactNode {
  const data = usePatchData();
  const output = useOutputStoreApi();
  const selected = useOutputUi((s) => s.controller);
  const shellSel = useShellUi((s) => s.selection);
  const current = selected ?? (shellSel?.k === 'controller' || shellSel?.k === 'port' ? shellSel.id : null);
  if (data.controllers.length === 0)
    return (
      <div className={css.body}>
        <p className={css.hint}>This project does not send to any lighting controller yet.</p>
        <div className={css.fixRow}>
          <Button
            size="compact"
            onClick={() => {
              output.getState().setAddSheet({ k: 'new' });
            }}
          >
            Add a controller by address…
          </Button>
        </div>
      </div>
    );
  return (
    <table className={css.table} aria-label="Controllers">
      <thead>
        <tr>
          {['Name', 'Protocol', 'Endpoint', 'Ports', 'Health', 'Output'].map((h) => (
            <th key={h} className={css.th} scope="col">
              {h}
            </th>
          ))}
          <th className={css.th} scope="col">
            <span className={css.srOnly}>Actions</span>
          </th>
        </tr>
      </thead>
      <tbody>
        {data.controllers.map((m) => (
          <ControllerRow
            key={m.controller.id}
            c={m.controller}
            health={m.health}
            selected={current === m.controller.id}
          />
        ))}
      </tbody>
    </table>
  );
}
