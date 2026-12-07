/**
 * Output (07 §6.2, M1 scope): the controllers of the stage with their health
 * (from the `devices` topic) and an enabled switch. Patching and the pixel
 * map arrive with M1e.
 */

import { StatusChip, Toggle } from '@/design';

import { submitSet } from '../engine/edits';
import { paths } from '../engine/docModel';
import { healthChip, useDeviceHealth } from '../engine/useDevices';
import { useControllers, useHasDocument } from '../engine/useDoc';
import { useContextMenu } from '../menus/Menu';
import { useServices, useShellUi } from '../services';
import * as ui from '../ui.css';
import { EmptyState } from './EmptyState';
import * as css from './modes.css';
import { type ControllerView } from '../engine/docModel';
import { type DeviceHealth } from '../engine/requests';

function ControllerRow({
  c,
  health,
  selected,
}: {
  c: ControllerView;
  health: DeviceHealth | undefined;
  selected: boolean;
}) {
  const services = useServices();
  const chip = healthChip(health?.state ?? null, c.enabled);
  const select = (): void => {
    services.ui.getState().select({ k: 'controller', id: c.id });
  };
  const toggle = (on: boolean): void => {
    void submitSet(services, paths.controllerEnabledDoc(c.id), on, `${on ? 'Enable' : 'Disable'} ${c.name}`);
  };
  const menu = useContextMenu(`${c.name} controller`, () => [
    {
      label: c.enabled ? 'Disable output' : 'Enable output',
      onSelect: () => {
        toggle(!c.enabled);
      },
    },
    { label: 'Show in inspector', onSelect: select },
  ]);
  const detail = health?.reasons.join(', ') ?? '';
  return (
    <tr
      className={css.tr}
      data-selected={selected || undefined}
      data-focus-key={`controller:${c.id}`}
      onFocusCapture={select}
      {...menu}
    >
      <td className={css.td}>
        <button type="button" className={ui.listRow} onClick={select} aria-label={`Select controller ${c.name}`}>
          <span className={ui.truncate}>{c.name}</span>
        </button>
      </td>
      <td className={css.td}>
        <span className={css.monoCell}>{c.protocol}</span>
      </td>
      <td className={css.td}>
        <span className={css.monoCell}>{c.endpoint}</span>
      </td>
      <td className={css.td}>{c.ports}</td>
      <td className={css.td}>
        <StatusChip
          state={chip.state}
          label={chip.label}
          lit={chip.state === 'ok'}
          {...(health?.fps === null || health?.fps === undefined
            ? {}
            : { value: `${String(Math.round(health.fps))} fps` })}
        />
        {detail !== '' && <span className={ui.muted}> {detail}</span>}
      </td>
      <td className={css.td}>
        <Toggle
          size="compact"
          pressed={c.enabled}
          onPressedChange={toggle}
          aria-label={`Output enabled: ${c.name}`}
          indicator="led"
        >
          {c.enabled ? 'On' : 'Off'}
        </Toggle>
      </td>
    </tr>
  );
}

export function OutputMode() {
  const controllers = useControllers();
  const hasDoc = useHasDocument();
  const health = useDeviceHealth();
  const selection = useShellUi((s) => s.selection);
  if (!hasDoc) {
    return (
      <EmptyState title="Output" next="Connect to an engine to see its controllers and their health.">
        Output lists the stage's controllers (Art-Net, sACN, DDP…) with live health and lets you enable or disable each
        one.
      </EmptyState>
    );
  }
  // Healthy = confirmed by the device (Online) or sending without errors (SendOnly: M1 protocols
  // have no reply channel, so a working device never reports Online).
  const sending = controllers.filter((c) => {
    const state = health.get(c.id)?.state;
    return c.enabled && (state === 'Online' || state === 'SendOnly');
  }).length;
  return (
    <div className={css.modeRoot}>
      <header className={css.modeHeader}>
        <h2 className={css.modeTitle}>Controllers</h2>
        <span className={css.modeSubtitle}>
          {String(controllers.length)} configured · {String(sending)} sending
        </span>
      </header>
      {controllers.length === 0 ? (
        <EmptyState
          title="No controllers yet"
          next="Adding and patching controllers arrives with the Stage editor (M1e)."
        >
          This project does not send to any lighting controller yet.
        </EmptyState>
      ) : (
        <div className={ui.scroll}>
          <table className={css.table} aria-label="Controllers">
            <thead>
              <tr>
                <th className={css.th} scope="col">
                  Name
                </th>
                <th className={css.th} scope="col">
                  Protocol
                </th>
                <th className={css.th} scope="col">
                  Endpoint
                </th>
                <th className={css.th} scope="col">
                  Ports
                </th>
                <th className={css.th} scope="col">
                  Health
                </th>
                <th className={css.th} scope="col">
                  Output
                </th>
              </tr>
            </thead>
            <tbody>
              {controllers.map((c) => (
                <ControllerRow
                  key={c.id}
                  c={c}
                  health={health.get(c.id)}
                  selected={selection?.k === 'controller' && selection.id === c.id}
                />
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}
