/**
 * Clipboard for graph fragments: writes `FRAGMENT_MIME` JSON plus a
 * text/plain copy (so fragments paste across windows and Studio instances),
 * reads it back with `parseFragment`; falls back to an in-window clipboard
 * when the async Clipboard API is not permitted.
 *
 * Owner: canvas agent.
 */

import { type GraphFragment } from '@/model';

export interface FragmentClipboard {
  readonly write: (fragment: GraphFragment) => Promise<void>;
  readonly read: () => Promise<GraphFragment | null>;
}

export function createFragmentClipboard(_nav?: Pick<Navigator, 'clipboard'>): FragmentClipboard {
  throw new Error('owner: canvas agent');
}
