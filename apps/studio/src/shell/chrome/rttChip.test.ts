import { describe, expect, it } from 'vitest';

import { RTT_WARN_MS, rttChip } from './TopBar';

describe('rttChip (the live Engine chip)', () => {
  it('fits every value in the 5-character slot; 100 ms and up read 99+ms in warn', () => {
    for (const ms of [0, 0.4, 1, 9.6, 42, 99, 99.4, 99.6, 100, 950, 12_345]) {
      const c = rttChip(ms);
      expect(c.value.length, `${String(ms)} ms`).toBeLessThanOrEqual(5);
      expect(c.title).toBe(`Engine ${String(Math.round(ms))} ms`);
      expect(c.state).toBe(Math.round(ms) >= RTT_WARN_MS ? 'warn' : 'ok');
    }
    expect(rttChip(1).value).toBe('1 ms');
    expect(rttChip(99).value).toBe('99 ms');
    expect(rttChip(950).value).toBe('99+ms');
  });
});
