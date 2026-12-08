/**
 * Quit with the show running (07 §2.2): on `app://quit-requested` a glass
 * dialog says what is live (outputs armed, transport playing, from
 * `engine.status`) and offers "Quit Studio, keep show running" (default and
 * focused when armed or playing), "Stop engine and quit" (sends
 * `sys.shutdown`, then answers `stop_engine`; only offered when this shell
 * spawned the engine) and Cancel (Escape). Nothing armed or playing and a
 * spawned engine: stops it without asking (spec rule). An engine this shell
 * did not spawn is never stopped by quitting.
 *
 * Owner: desktop agent.
 */

import { type ReactElement } from 'react';

import { type DesktopHost } from './desktopHost';

export function QuitDialog(props: { readonly host: DesktopHost }): ReactElement | null {
  void props;
  throw new Error('owner: desktop agent');
}
