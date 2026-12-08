import { describe, expect, it } from 'vitest';

import { hasErrorDiagnostics, parseReflectResult, ReflectScheduler, type ReflectState } from './reflect';

/** Manual timers + controllable RPC answers. */
function rig(opts: { memo?: number } = {}) {
  let now = 0;
  let nextId = 1;
  let timers: { id: number; at: number; cb: () => void }[] = [];
  const calls: string[] = [];
  const pending = new Map<string, { resolve: (v: unknown) => void; reject: (e: unknown) => void }[]>();
  const states: ReflectState[] = [];
  const s = new ReflectScheduler({
    reflect: (source) => {
      calls.push(source);
      return new Promise((resolve, reject) => {
        const list = pending.get(source) ?? [];
        list.push({ resolve, reject });
        pending.set(source, list);
      });
    },
    onState: (st) => states.push(st),
    setTimer: (cb, ms) => {
      const id = nextId++;
      timers.push({ id, at: now + ms, cb });
      return id;
    },
    clearTimer: (h) => {
      timers = timers.filter((t) => t.id !== h);
    },
    ...(opts.memo === undefined ? {} : { memo: opts.memo }),
  });
  const advance = (ms: number): void => {
    now += ms;
    for (;;) {
      const due = timers.filter((t) => t.at <= now).sort((a, b) => a.at - b.at)[0];
      if (due === undefined) break;
      timers = timers.filter((t) => t !== due);
      due.cb();
    }
  };
  const answer = async (source: string, diagnostics: unknown[] = [], ty: string | null = 'user.shader:x') => {
    const p = pending.get(source)?.shift();
    p?.resolve({ ty, descriptor: ty === null ? null : { ty }, diagnostics });
    await Promise.resolve();
    await Promise.resolve();
  };
  const fail = async (source: string, message: string) => {
    pending.get(source)?.shift()?.reject(new Error(message));
    await Promise.resolve();
    await Promise.resolve();
  };
  return { s, calls, states, advance, answer, fail };
}

const ERR = { severity: 'Error', code: 'E0701', message: 'bad', span: { line: 1, col: 1, len: 2 } };

describe('parseReflectResult', () => {
  it('narrows untrusted results and keeps spans', () => {
    expect(parseReflectResult(null)).toBeNull();
    expect(parseReflectResult({ ty: 'x' })).toBeNull();
    const r = parseReflectResult({
      ty: 'user.shader:a',
      descriptor: { ty: 'user.shader:a' },
      diagnostics: [ERR, { code: 'W0703', message: 'm', severity: 'Warning', span: { line: 0, col: 1, len: 1 } }, 7],
    });
    expect(r?.ty).toBe('user.shader:a');
    expect(r?.diagnostics).toEqual([
      { severity: 'Error', code: 'E0701', message: 'bad', target: null, span: { line: 1, col: 1, len: 2 } },
      { severity: 'Warning', code: 'W0703', message: 'm', target: null },
    ]);
    expect(parseReflectResult({ diagnostics: [], descriptor: { a: 1 } })).toEqual({
      ty: null,
      descriptor: null,
      diagnostics: [],
    });
  });

  it('detects errors', () => {
    expect(hasErrorDiagnostics([])).toBe(false);
    expect(hasErrorDiagnostics([{ severity: 'Warning', code: 'W', message: '' }])).toBe(false);
    expect(hasErrorDiagnostics([{ severity: 'Error', code: 'E', message: '' }])).toBe(true);
  });
});

describe('ReflectScheduler', () => {
  it('debounces typing into one request for the latest text', async () => {
    const r = rig();
    r.s.update('a');
    r.advance(100);
    r.s.update('ab');
    r.advance(100);
    r.s.update('abc');
    expect(r.calls).toEqual([]);
    r.advance(150);
    expect(r.calls).toEqual(['abc']);
    expect(r.states.at(-1)).toEqual({ kind: 'pending', source: 'abc' });
    await r.answer('abc', [ERR]);
    expect(r.states.at(-1)).toMatchObject({ kind: 'done', source: 'abc', hasErrors: true });
  });

  it('keeps one request in flight and drops stale answers', async () => {
    const r = rig();
    r.s.update('one');
    r.advance(150);
    r.s.update('two');
    r.advance(150);
    // 'two' waits for 'one' to answer.
    expect(r.calls).toEqual(['one']);
    await r.answer('one');
    expect(r.states.some((s) => s.kind === 'done' && s.source === 'one')).toBe(false);
    expect(r.calls).toEqual(['one', 'two']);
    await r.answer('two');
    expect(r.states.at(-1)).toMatchObject({ kind: 'done', source: 'two', hasErrors: false });
  });

  it('waits for the debounce of a newer text after a stale answer', async () => {
    const r = rig();
    r.s.update('one');
    r.advance(150);
    r.s.update('two');
    await r.answer('one');
    expect(r.calls).toEqual(['one']);
    r.advance(150);
    expect(r.calls).toEqual(['one', 'two']);
  });

  it('answers memoized sources at once (editor undo/redo) and evicts LRU', async () => {
    const r = rig({ memo: 2 });
    for (const t of ['a', 'b', 'c']) {
      r.s.update(t);
      r.advance(150);
      await r.answer(t);
    }
    expect(r.calls).toEqual(['a', 'b', 'c']);
    r.s.update('b');
    expect(r.states.at(-1)).toMatchObject({ kind: 'done', source: 'b' });
    r.s.update('a'); // evicted
    expect(r.states.at(-1)).toEqual({ kind: 'pending', source: 'a' });
    r.advance(150);
    expect(r.calls.at(-1)).toBe('a');
  });

  it('flush bypasses the debounce and resolves with the current state', async () => {
    const r = rig();
    r.s.update('x');
    const p = r.s.flush();
    expect(r.calls).toEqual(['x']);
    await r.answer('x', [ERR]);
    await expect(p).resolves.toMatchObject({ kind: 'done', source: 'x', hasErrors: true });
    await expect(r.s.flush()).resolves.toMatchObject({ kind: 'done', source: 'x' });
  });

  it('resolves a flush for a text that was replaced while in flight', async () => {
    const r = rig();
    r.s.update('x');
    const p = r.s.flush();
    r.s.update('y');
    await r.answer('x');
    await expect(p).resolves.toMatchObject({ kind: 'done', source: 'x' });
    expect(r.calls).toEqual(['x']);
  });

  it('reports failures (disconnected) and retries on demand', async () => {
    const r = rig();
    r.s.update('x');
    r.advance(150);
    await r.fail('x', 'Not connected');
    expect(r.states.at(-1)).toEqual({ kind: 'failed', source: 'x', message: 'Not connected' });
    r.s.retry();
    r.advance(150);
    expect(r.calls).toEqual(['x', 'x']);
    await r.answer('x');
    expect(r.states.at(-1)).toMatchObject({ kind: 'done', source: 'x' });
    r.s.retry(true);
    expect(r.states.at(-1)).toEqual({ kind: 'pending', source: 'x' });
  });

  it('treats a malformed answer as a failure', async () => {
    const r = rig();
    r.s.update('x');
    r.advance(150);
    const p = r.s.flush();
    // the in-flight request answers garbage
    r.calls.length = 0;
    await r.answer('x', 'nope' as unknown as unknown[]);
    await expect(p).resolves.toMatchObject({ kind: 'failed', source: 'x' });
  });

  it('stops after dispose and settles waiters', async () => {
    const r = rig();
    r.s.update('x');
    const p = r.s.flush();
    r.s.dispose();
    await expect(p).resolves.toMatchObject({ kind: 'failed', source: 'x' });
    const before = r.states.length;
    await r.answer('x');
    r.s.update('y');
    r.advance(500);
    expect(r.states.length).toBe(before);
  });

  it('turns a synchronous RPC throw into a failure', async () => {
    const states: ReflectState[] = [];
    const s = new ReflectScheduler({
      reflect: () => {
        throw new Error('offline');
      },
      onState: (st) => states.push(st),
    });
    s.update('z');
    await expect(s.flush()).resolves.toEqual({ kind: 'failed', source: 'z', message: 'offline' });
    s.dispose();
  });
});
