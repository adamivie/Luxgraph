import { describe, expect, it } from 'vitest';

import { pairDevice, PairingError } from '@/net';

import { attached, createFakeDesktopHost } from '../../../tests/unit/support/fakeDesktopHost';
import { desktopTokenStore, pairThroughShell } from './desktopConnection';

const URL_A = 'ws://127.0.0.1:41000/ws';

describe('desktop owner token', () => {
  it('reads the token of the attached engine on every load', async () => {
    const host = createFakeDesktopHost(attached(URL_A));
    const store = desktopTokenStore(host, URL_A);
    expect(await store.load()).toBe('test-token');
    host.token = 'rotated';
    expect(await store.load()).toBe('rotated');
  });

  it('waits for a restart to finish, then hands out the new token', async () => {
    const host = createFakeDesktopHost({ state: 'restarting', attempt: 1, max: 3, inMs: 500 });
    const store = desktopTokenStore(host, URL_A, 5000);
    const loading = store.load();
    host.token = 'after-restart';
    host.setStatus({ state: 'spawning', attempt: 1, safeMode: false });
    host.setStatus(attached(URL_A));
    expect(await loading).toBe('after-restart');
  });

  it('has no token for an engine at another address, a failed engine or after the wait', async () => {
    expect(await desktopTokenStore(createFakeDesktopHost(attached(URL_A)), 'ws://127.0.0.1:1/ws').load()).toBeNull();
    const failed = createFakeDesktopHost({ state: 'failed', error: { kind: 'bind_failed', message: 'port' } });
    expect(await desktopTokenStore(failed, URL_A).load()).toBeNull();
    const slow = createFakeDesktopHost({ state: 'spawning', attempt: 0, safeMode: false });
    expect(await desktopTokenStore(slow, URL_A, 10).load()).toBeNull();
  });
});

describe('pairing through the shell', () => {
  it('pairs a remote engine with the shell’s request', async () => {
    const host = createFakeDesktopHost(attached(URL_A));
    const token = await pairDevice(
      'ws://foh:7700/ws',
      '123 456',
      'LuxGraph Studio on Linux',
      pairThroughShell(host, 'ws://foh:7700/ws'),
    );
    expect(token).toBe('device-token');
    expect(host.calls.at(-1)).toEqual({
      cmd: 'engine_pair',
      args: { url: 'ws://foh:7700/ws', code: '123456', deviceName: 'LuxGraph Studio on Linux' },
    });
  });

  it('maps the shell’s refusals to the web pairing errors', async () => {
    for (const [reason, expected] of [
      ['locked_out', 'locked_out'],
      ['rejected', 'rejected'],
      ['bad_response', 'bad_response'],
      ['network', 'network'],
    ] as const) {
      const host = createFakeDesktopHost(attached(URL_A));
      const refusing = {
        ...host,
        pair: () => Promise.reject(new PairingError(reason, 'refused')),
      };
      const err = await pairDevice(
        'ws://foh:7700/ws',
        '123456',
        'x',
        pairThroughShell(refusing, 'ws://foh:7700/ws'),
      ).catch((e: unknown) => e);
      expect(err).toBeInstanceOf(PairingError);
      expect((err as PairingError).reason).toBe(expected);
    }
  });
});
