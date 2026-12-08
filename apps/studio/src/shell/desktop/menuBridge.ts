/**
 * Native menu ↔ command registry: `menu://command {id}` runs the registry
 * command `id` (unknown ids are reported once as a warning toast, never
 * thrown), and the menu state (undo/redo availability, connection, show
 * mode) is pushed with `syncMenu` whenever it changes (deduplicated).
 *
 * Owner: desktop agent.
 */

import { type CommandRegistry } from '../commands/registry';
import { type DesktopHost, type Unsubscribe } from './desktopHost';

export function bridgeMenus(host: DesktopHost, registry: CommandRegistry): Unsubscribe {
  void host;
  void registry;
  throw new Error('owner: desktop agent');
}
