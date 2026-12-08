import { describe, expect, it } from 'vitest';

import {
  decodeTelemetryFrames,
  encodeTelemetryFrames,
  GPU_NONE,
  GpuTiming,
  gpuNs,
  isKernelEntry,
  isTelemetryError,
  kernelId,
  kernelNode,
  type TelemetryMessage,
} from './telemetryFrames';

// The Rust fixture (`fixtures/telemetry/`) is decoded by tests/node/telemetry-frames-fixture.test.ts.

const MESSAGE: TelemetryMessage = {
  gpu_timing: GpuTiming.measured,
  gpu_lag: 2,
  dropped: 1,
  frame_budget_ns: 16_666_667,
  records: [
    {
      frame: 2 ** 40 + 3,
      epoch: 7,
      wake_lateness_ns: -5,
      phase_ns: [1, 2, 3, 4, 5, 6, 7, 8],
      arr_ns: 0,
      cpu_render_ns: 9,
      gpu_frame_ns: 10,
      events_drained: 1,
      events_dropped: 0,
      flags: 1,
      other_nodes_ns: 4,
      nodes: [
        { instance: 0, node: kernelNode(3), cpu_ns: 0, gpu_ns: 11 },
        { instance: 1, node: 2, cpu_ns: 400, gpu_ns: 0 },
      ],
    },
  ],
};

describe('telemetry_frames codec (M1c-C1 X5)', () => {
  it('round-trips, u64 frames and kernel entries included', () => {
    const back = decodeTelemetryFrames(encodeTelemetryFrames(MESSAGE));
    expect(back).toEqual(MESSAGE);
    if (isTelemetryError(back)) throw new Error('decode failed');
    const k = back.records[0]?.nodes[0]?.node ?? 0;
    expect(isKernelEntry(k)).toBe(true);
    expect(kernelId(k)).toBe(3);
    expect(gpuNs(back.records[0]?.nodes[1]?.gpu_ns ?? -1)).toBe(0);
  });

  it('forces "not measured" GPU values unless measured, as the engine does', () => {
    const back = decodeTelemetryFrames(encodeTelemetryFrames({ ...MESSAGE, gpu_timing: GpuTiming.unsupported }));
    if (isTelemetryError(back)) throw new Error('decode failed');
    expect(back.records[0]?.gpu_frame_ns).toBe(GPU_NONE);
    expect(back.records[0]?.nodes.map((n) => gpuNs(n.gpu_ns))).toEqual([null, null]);
  });

  it('reports malformed payloads as values', () => {
    expect(decodeTelemetryFrames(new Uint8Array(3))).toEqual({ error: 'short', at: 0 });
    const ok = encodeTelemetryFrames({
      gpu_timing: GpuTiming.cpuBackend,
      gpu_lag: 0,
      dropped: 0,
      frame_budget_ns: 16_666_667,
      records: [],
    });
    const badVersion = ok.slice();
    badVersion[0] = 9;
    expect(decodeTelemetryFrames(badVersion)).toEqual({ error: 'version', version: 9 });
    const badTiming = ok.slice();
    badTiming[1] = 7;
    expect(decodeTelemetryFrames(badTiming)).toEqual({ error: 'gpu_timing', value: 7 });
    const trailing = new Uint8Array(ok.length + 2);
    trailing.set(ok);
    expect(decodeTelemetryFrames(trailing)).toEqual({ error: 'trailing', bytes: 2 });
    const truncated = encodeTelemetryFrames(MESSAGE);
    expect(decodeTelemetryFrames(truncated.subarray(0, truncated.length - 4))).toMatchObject({ error: 'short' });
  });
});
