import { describe, expect, it } from 'vitest';

import { type EntityId } from '@/model';
import { LuxRpcError, type StreamSpec } from '@/net';

import { type BloomCompositor, type RgbaImage } from './bloomCompositor';
import { encodeTapImage } from './imageFrame';
import { type TapCandidate } from './tapScheduler';
import {
  BUSY_FALLBACK,
  busyReasonOf,
  parseStreamClosed,
  type StreamClosedNotice,
  TapHub,
  type TapTransport,
} from './useNodeTaps';

// M1c-C1: inner-node taps carry `at` (X1), refusals carry the engine's message (dev 11), and a
// stream the engine ends because its node was removed clears the thumbnail (dev 12).

interface FakeStream {
  readonly spec: StreamSpec;
  readonly id: number;
  readonly onPayload: (p: Uint8Array) => void;
  released: boolean;
}

function fakeTransport(): TapTransport & {
  readonly streams: FakeStream[];
  readonly fail: (spec: StreamSpec, err: unknown) => void;
  readonly close: (n: StreamClosedNotice) => void;
} {
  const streams: FakeStream[] = [];
  const errors = new Set<(spec: StreamSpec, err: unknown) => void>();
  const closed = new Set<(n: StreamClosedNotice) => void>();
  return {
    streams,
    openStream: (spec, onPayload) => {
      const s: FakeStream = { spec, id: 100 + streams.length, onPayload, released: false };
      streams.push(s);
      return {
        streamId: () => s.id,
        release: () => {
          s.released = true;
        },
      };
    },
    onStreamError: (fn) => {
      errors.add(fn);
      return () => errors.delete(fn);
    },
    onStreamClosed: (fn) => {
      closed.add(fn);
      return () => closed.delete(fn);
    },
    fail: (spec, err) => {
      for (const fn of errors) fn(spec, err);
    },
    close: (n) => {
      for (const fn of closed) fn(n);
    },
  };
}

const candidate = (node: EntityId): TapCandidate => ({
  node,
  port: 'out',
  preview: 'thumb',
  selected: false,
  hoveredSince: null,
  graphOutput: false,
  pinned: false,
  areaFraction: 0.1,
  editedAt: null,
});

const compositor = (): BloomCompositor => ({
  supported: true,
  bloom: (image: RgbaImage) =>
    Promise.resolve({ width: image.w, height: image.h, close: () => undefined } as unknown as ImageBitmap),
  dispose: () => undefined,
});

const flush = async (): Promise<void> => {
  for (let i = 0; i < 5; i += 1) await Promise.resolve();
};

function setup(at: readonly EntityId[]): { readonly hub: TapHub; readonly t: ReturnType<typeof fakeTransport> } {
  const hub = new TapHub({ now: () => 1000, compositor, snapshots: null });
  const t = fakeTransport();
  hub.attach(t);
  hub.setContext({ graph: 'G', instance: null, at });
  return { hub, t };
}

describe('TapHub inside inline subgraphs (M1c-C1 X1)', () => {
  it('sends the host chain as `at`, and omits it at the root', () => {
    const inner = setup(['H1', 'H2']);
    inner.hub.apply([candidate('N')]);
    expect(inner.t.streams[0]?.spec.params).toMatchObject({ graph: 'G', at: ['H1', 'H2'], node: 'N', port: 'out' });

    const root = setup([]);
    root.hub.apply([candidate('N')]);
    expect(root.t.streams[0]?.spec.params).not.toHaveProperty('at');
  });

  it('keys inner thumbnails apart from same-id root nodes and switching the chain closes every tap', () => {
    const { hub, t } = setup([]);
    const rootKey = hub.keyOf('N', 'out');
    hub.apply([candidate('N')]);
    hub.setContext({ graph: 'G', instance: null, at: ['H'] });
    expect(t.streams[0]?.released).toBe(true);
    expect(hub.keyOf('N', 'out')).not.toBe(rootKey);
  });
});

describe('TapHub busy reasons (A2 deviation 11)', () => {
  it("records the engine's Busy message for the chip", () => {
    const { hub, t } = setup([]);
    hub.apply([candidate('N')]);
    const spec = t.streams[0]?.spec;
    if (spec === undefined) throw new Error('no stream');
    const err = new LuxRpcError(
      -32011,
      'busy',
      {
        code: 'Busy',
        retry_after_ms: 1000,
        message: 'every preview slot of this graph is in use by this Studio (8 of 8)',
      },
      'stream.open',
    );
    t.fail(spec, err);
    const s = hub.getSnapshot();
    expect(s.busy.has('N')).toBe(true);
    expect(s.busyReason.get('N')).toBe('every preview slot of this graph is in use by this Studio (8 of 8)');
    expect(s.open.has('N')).toBe(false);
  });

  it('falls back to a generic reason without a message', () => {
    expect(busyReasonOf(new LuxRpcError(-32011, 'busy', { code: 'Busy', retry_after_ms: 5 }, null))).toBe(
      BUSY_FALLBACK,
    );
    expect(busyReasonOf(new Error('x'))).toBe(BUSY_FALLBACK);
  });
});

describe('TapHub stream.closed (A2 deviation 12)', () => {
  it('parses the notification', () => {
    expect(parseStreamClosed({ stream_id: 3, kind: 'node_tap', reason: 'target_removed', message: 'm' })).toEqual({
      streamId: 3,
      reason: 'target_removed',
      message: 'm',
    });
    expect(parseStreamClosed({ stream_id: 'x' })).toBeNull();
    expect(parseStreamClosed(null)).toBeNull();
  });

  it('closes the tap and clears the thumbnail of a removed node', async () => {
    const { hub, t } = setup([]);
    hub.apply([candidate('N'), candidate('M')]);
    const [n, m] = t.streams;
    if (n === undefined || m === undefined) throw new Error('no streams');
    const img = encodeTapImage({ kind: 'rgba8', w: 1, h: 1, texels: new Uint8ClampedArray([9, 9, 9, 255]) });
    n.onPayload(img);
    m.onPayload(img);
    await flush();
    const key = hub.keyOf('N', 'out');
    expect(hub.cache.get(key)).toBeDefined();
    t.close({ streamId: n.id, reason: 'target_removed', message: 'Node "Blur" was removed' });
    expect(n.released).toBe(true);
    expect(hub.getSnapshot().open.has('N')).toBe(false);
    expect(hub.cache.get(key)).toBeUndefined();
    // Other streams and other reasons keep their bitmap (paused).
    t.close({ streamId: m.id, reason: 'project_closed', message: '' });
    expect(hub.cache.get(hub.keyOf('M', 'out'))?.live).toBe(false);
  });

  it('ignores notices for streams it does not hold', () => {
    const { hub, t } = setup([]);
    hub.apply([candidate('N')]);
    t.close({ streamId: 9999, reason: 'target_removed', message: '' });
    expect(hub.getSnapshot().open.has('N')).toBe(true);
  });
});
