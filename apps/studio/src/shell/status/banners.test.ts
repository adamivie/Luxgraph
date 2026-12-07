import { describe, expect, it } from 'vitest';

import { type EngineStatus } from '@/net';

import { deriveBanners } from './banners';

const status = (over: Partial<EngineStatus> = {}): EngineStatus => ({
  version: '0.1.0',
  doc_rev: 1,
  epoch: 1,
  dirty: false,
  armed: false,
  blackout: false,
  render_stalled: false,
  compiling: false,
  render_hz: 60,
  ...over,
});

const live = { kind: 'live', rev: 1, epoch: 1, rttMs: 2 } as const;

describe('deriveBanners', () => {
  it('shows nothing while live and healthy', () => {
    expect(deriveBanners({ conn: live, everLive: true, status: status() })).toEqual([]);
  });

  it('offers a retry while reconnecting and says the show is unaffected', () => {
    const [b] = deriveBanners({
      conn: { kind: 'reconnecting', since: 0, attempt: 3, resumable: true },
      everLive: true,
      status: status(),
    });
    expect(b).toMatchObject({ kind: 'reconnecting', severity: 'warn', action: 'retry' });
    expect(b?.message).toContain('the show is unaffected (attempt 3)');
  });

  it('leaves the first connect to the connection screen', () => {
    expect(deriveBanners({ conn: { kind: 'connecting', attempt: 1 }, everLive: false, status: null })).toEqual([]);
    expect(
      deriveBanners({ conn: { kind: 'auth_required', method: 'pairing' }, everLive: false, status: null }),
    ).toEqual([]);
    expect(deriveBanners({ conn: { kind: 'connecting', attempt: 2 }, everLive: true, status: null })[0]).toMatchObject({
      kind: 'reconnecting',
      action: 'retry',
      message: expect.stringContaining('(attempt 2)') as unknown,
    });
    expect(
      deriveBanners({ conn: { kind: 'auth_required', method: 'pairing' }, everLive: true, status: null })[0],
    ).toMatchObject({
      kind: 'auth',
      action: 'connection',
    });
  });

  it('reports engine conditions only while the engine is reachable', () => {
    const bad = status({ safe_mode: { kind: 'crash_loop', signature: 'abc' }, render_stalled: true, blackout: true });
    expect(deriveBanners({ conn: live, everLive: true, status: bad }).map((b) => b.kind)).toEqual([
      'safe_mode',
      'render_stalled',
      'blackout',
    ]);
    expect(deriveBanners({ conn: live, everLive: true, status: bad })[0]?.message).toContain('crash loop (crash abc)');
    expect(
      deriveBanners({
        conn: { kind: 'reconnecting', since: 0, attempt: 1, resumable: true },
        everLive: true,
        status: bad,
      }).map((b) => b.kind),
    ).toEqual(['reconnecting']);
  });
});
