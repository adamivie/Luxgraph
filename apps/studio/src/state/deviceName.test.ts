import { describe, expect, it } from 'vitest';

import { browserDeviceName, knownBrowserDeviceName } from './connection';

const CHROME_LINUX =
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36';
const FIREFOX_MAC = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14.5; rv:131.0) Gecko/20100101 Firefox/131.0';
const EDGE_WINDOWS =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36 Edg/140.0.0.0';

describe('browser device names (friendly default client names, M1c-C1)', () => {
  it('names the browser and the OS', () => {
    expect(browserDeviceName(CHROME_LINUX)).toBe('Chrome on Linux');
    expect(browserDeviceName(FIREFOX_MAC)).toBe('Firefox on macOS');
    expect(browserDeviceName(EDGE_WINDOWS)).toBe('Edge on Windows');
  });

  it('gives no default name for an agent that names neither', () => {
    expect(browserDeviceName('curl/8.0')).toBe('Browser');
    expect(knownBrowserDeviceName('curl/8.0')).toBeNull();
    expect(knownBrowserDeviceName(CHROME_LINUX)).toBe('Chrome on Linux');
  });
});
