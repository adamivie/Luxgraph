import { waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { createInProcessPort, memoryTokenStore } from '@/net';
import { createEngineConnection, createStudioStore, type EngineConnection } from '@/state';

import { MockEngine } from '../../../tests/mock-engine/MockEngine';
import { EngineHost, validateEngineUrl } from './EngineHost';

describe('validateEngineUrl', () => {
  it('normalises engine addresses', () => {
    expect(validateEngineUrl('192.168.1.20:7700')).toEqual({ url: 'ws://192.168.1.20:7700/ws' });
    expect(validateEngineUrl('http://studio.local:7700/')).toEqual({ url: 'ws://studio.local:7700/ws' });
    expect(validateEngineUrl('https://show.example/engine/ws')).toEqual({ url: 'wss://show.example/engine/ws' });
    expect(validateEngineUrl(' ws://h:1/ws#x ')).toEqual({ url: 'ws://h:1/ws' });
  });

  it('rejects empty, malformed, credentialed and non-websocket addresses', () => {
    expect(validateEngineUrl('')).toHaveProperty('error');
    expect(validateEngineUrl('ws://')).toHaveProperty('error');
    expect(validateEngineUrl('ftp://h/ws')).toEqual({ error: 'The engine address must start with ws:// or wss://.' });
    expect(validateEngineUrl('ws://user:pw@h/ws')).toEqual({ error: 'Do not put credentials in the address.' });
  });
});

describe('EngineHost', () => {
  function setup() {
    const engine = new MockEngine();
    const store = createStudioStore();
    const created: EngineConnection[] = [];
    const host = new EngineHost(({ url }) => {
      const c = createEngineConnection({
        url,
        authMode: 'token',
        tokens: memoryTokenStore('test-token'),
        store,
        spawnNet: () => createInProcessPort(engine.socketFactory),
        spawnDecoder: null,
      });
      created.push(c);
      return c;
    });
    return { engine, store, host, created };
  }

  it('connects, tracks everLive and notifies subscribers', async () => {
    const { host, created } = setup();
    const listener = vi.fn();
    host.subscribe(listener);
    const c = host.connect('ws://a/ws');
    expect(host.getSnapshot()).toMatchObject({ connection: c, url: 'ws://a/ws', everLive: false });
    await waitFor(() => {
      expect(host.getSnapshot().everLive).toBe(true);
    });
    expect(created).toHaveLength(1);
    expect(listener).toHaveBeenCalled();
    host.dispose();
  });

  it('reuses the connection for the same address and replaces it for another', async () => {
    const { host, created } = setup();
    const a = host.connect('ws://a/ws');
    await waitFor(() => {
      expect(host.getSnapshot().everLive).toBe(true);
    });
    expect(host.connect('ws://a/ws')).toBe(a);
    const dispose = vi.spyOn(a, 'dispose');
    const b = host.connect('ws://b/ws');
    expect(b).not.toBe(a);
    expect(dispose).toHaveBeenCalled();
    expect(host.getSnapshot()).toMatchObject({ connection: b, url: 'ws://b/ws', everLive: false });
    expect(created).toHaveLength(2);
    host.disconnect();
    expect(host.getSnapshot()).toMatchObject({ connection: null, url: 'ws://b/ws', everLive: false });
  });
});
