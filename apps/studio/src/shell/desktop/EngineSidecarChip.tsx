/**
 * Status-bar chip for the desktop engine (07 §2.2, §21.2): glowing state chip
 * (attached / starting / restarting n of 3 with countdown / stopped / failed /
 * remote) with glyph + text; its popover shows pid, project, "Restart",
 * "Restart in safe mode", "Show engine log" (tail in a mono well, copyable)
 * and, when failed, the failure reason with the log tail. Desktop only.
 *
 * Owner: desktop agent.
 */

import { type ReactElement } from 'react';

import { type DesktopHost } from './desktopHost';

export function EngineSidecarChip(props: { readonly host: DesktopHost }): ReactElement {
  void props;
  throw new Error('owner: desktop agent');
}
