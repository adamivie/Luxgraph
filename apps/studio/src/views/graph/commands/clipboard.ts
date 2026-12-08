/**
 * Clipboard for graph fragments: writes `FRAGMENT_MIME` JSON plus a
 * text/plain copy (so fragments paste across windows and Studio instances),
 * reads it back with `parseFragment`; falls back to an in-window clipboard
 * when the async Clipboard API is not permitted.
 *
 * Owner: canvas agent.
 */

import { FRAGMENT_MIME, type GraphFragment, parseFragment } from '@/model';

export interface FragmentClipboard {
  readonly write: (fragment: GraphFragment) => Promise<void>;
  readonly read: () => Promise<GraphFragment | null>;
}

/**
 * Browsers only accept `text/plain`, `text/html` and `image/png` in async
 * clipboard writes; custom formats need the `web ` prefix (Chromium web
 * custom formats). The fragment travels as `text/plain` JSON everywhere and
 * as the custom format where supported.
 */
const WEB_MIME = `web ${FRAGMENT_MIME}`;

export function createFragmentClipboard(nav?: Pick<Navigator, 'clipboard'>): FragmentClipboard {
  let local: GraphFragment | null = null;
  const clip = (): Clipboard | null => {
    const n = nav ?? (typeof navigator === 'undefined' ? undefined : navigator);
    // `clipboard` is missing on insecure origins and in some embedded webviews.
    const c: Clipboard | undefined = n?.clipboard;
    return c ?? null;
  };
  return {
    write: async (fragment) => {
      local = fragment;
      const c = clip();
      if (c === null) return;
      const text = JSON.stringify(fragment);
      try {
        if (typeof ClipboardItem !== 'undefined' && typeof c.write === 'function') {
          const plain = new Blob([text], { type: 'text/plain' });
          const custom = new Blob([text], { type: WEB_MIME });
          try {
            await c.write([new ClipboardItem({ 'text/plain': plain, [WEB_MIME]: custom })]);
            return;
          } catch {
            // Custom formats unsupported: plain text below.
          }
        }
        await c.writeText(text);
      } catch {
        // Permission denied: the in-window copy above still pastes here.
      }
    },
    read: async () => {
      const c = clip();
      if (c !== null) {
        try {
          const text = await c.readText();
          const parsed = parseFragment(text);
          if (parsed !== null) return parsed;
          // Something else is on the system clipboard: the user copied text after the fragment.
          if (text !== '') return null;
        } catch {
          // Read not permitted: fall back to the in-window copy.
        }
      }
      return local;
    },
  };
}
