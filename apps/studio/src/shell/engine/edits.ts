/**
 * Discrete document edits from views (toggles, menus): one `Set` command with
 * an optimistic prediction (07 §4.5). Failures surface as toasts.
 */

import { type DocPath } from '@/net';

import { reportFailure } from './calls';
import { setCommand, writeAtPointer } from './docModel';
import { type ShellServices } from '../services';

export async function submitSet(
  services: ShellServices,
  path: DocPath,
  value: unknown,
  label: string,
): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'edit:offline' });
    return false;
  }
  try {
    await sync.submit({
      commands: [setCommand(path, value)],
      label,
      predict: (draft) => {
        writeAtPointer(draft, path, value);
      },
    });
    return true;
  } catch (err) {
    reportFailure(services.toasts, err, label);
    return false;
  }
}
