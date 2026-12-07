import { describe, expect, it, vi } from 'vitest';

import { type MainToNet, type NetToMain } from './messages';
import { portFromWorker, type WorkerLike } from './port';

class FakeWorker implements WorkerLike {
  posted: MainToNet[] = [];
  terminated = false;
  private readonly listeners = new Set<(ev: MessageEvent<NetToMain>) => void>();
  postMessage(msg: MainToNet, _transfer: Transferable[]): void {
    this.posted.push(msg);
  }
  addEventListener(_type: 'message', l: (ev: MessageEvent<NetToMain>) => void): void {
    this.listeners.add(l);
  }
  removeEventListener(_type: 'message', l: (ev: MessageEvent<NetToMain>) => void): void {
    this.listeners.delete(l);
  }
  terminate(): void {
    this.terminated = true;
  }
  emit(data: NetToMain): void {
    for (const l of this.listeners) l(new MessageEvent('message', { data }));
  }
}

describe('portFromWorker', () => {
  it('posts, delivers messages to subscribers until unsubscribed, and terminates', () => {
    const w = new FakeWorker();
    const port = portFromWorker(w);
    port.post({ t: 'connect', url: 'ws://x/ws' });
    expect(w.posted).toEqual([{ t: 'connect', url: 'ws://x/ws' }]);

    const listener = vi.fn();
    const off = port.subscribe(listener);
    w.emit({ t: 'text', data: 'a' });
    off();
    w.emit({ t: 'text', data: 'b' });
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener).toHaveBeenCalledWith({ t: 'text', data: 'a' });

    port.terminate();
    expect(w.terminated).toBe(true);
  });
});
