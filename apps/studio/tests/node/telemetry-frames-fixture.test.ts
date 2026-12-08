import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { describe, expect, it } from 'vitest';

import { createHeader, HEADER_LEN, Lxb1Kind, parseHeader } from '../../src/preview/lxb1';
import {
  decodeTelemetryFrames,
  encodeTelemetryFrames,
  GPU_NONE,
  GpuTiming,
  gpuNs,
  isKernelEntry,
  isTelemetryError,
  kernelId,
  type TelemetryMessage,
} from '../../src/preview/telemetryFrames';

/** Written by `lux-api`'s generated test (`LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`). */
const DIR = fileURLToPath(new URL('../../../../fixtures/telemetry/', import.meta.url));

interface Expected {
  readonly messages: readonly TelemetryMessage[];
}

/** The LXB1 messages of the fixture, as payloads (each is one complete chunk). */
function payloads(bin: Uint8Array): Uint8Array[] {
  const out: Uint8Array[] = [];
  const h = createHeader();
  let at = 0;
  while (at < bin.length) {
    const len = new DataView(bin.buffer, bin.byteOffset + at + 24, 4).getUint32(0, true);
    const msg = bin.subarray(at, at + HEADER_LEN + len);
    expect(parseHeader(msg, h)).toBeNull();
    expect(h.kind).toBe(Lxb1Kind.telemetryFrames);
    out.push(msg.subarray(HEADER_LEN));
    at += HEADER_LEN + len;
  }
  return out;
}

describe('telemetry_frames decoder (M1c-C1 X5)', () => {
  const bin = new Uint8Array(readFileSync(`${DIR}telemetry_frames.bin`));
  const expected = JSON.parse(readFileSync(`${DIR}telemetry_frames.json`, 'utf8')) as Expected;

  it('decodes the Rust fixture exactly', () => {
    const got = payloads(bin).map(decodeTelemetryFrames);
    expect(got).toEqual(expected.messages);
  });

  it('keeps "not measured" GPU time distinct from a measured 0', () => {
    const [first, second] = payloads(bin).map(decodeTelemetryFrames);
    if (first === undefined || second === undefined || isTelemetryError(first) || isTelemetryError(second))
      throw new Error('fixture does not decode');
    expect(first.gpu_timing).toBe(GpuTiming.measured);
    const cpuNode = first.records[0]?.nodes.find((n) => !isKernelEntry(n.node));
    expect(gpuNs(cpuNode?.gpu_ns ?? -1)).toBe(0);
    const kernel = first.records[0]?.nodes.find((n) => isKernelEntry(n.node));
    expect(kernelId(kernel?.node ?? 0)).toBe(0);
    expect(second.gpu_timing).toBe(GpuTiming.unsupported);
    expect(gpuNs(second.records[0]?.gpu_frame_ns ?? 0)).toBeNull();
    expect(second.records[0]?.nodes[0]?.gpu_ns).toBe(GPU_NONE);
  });

  it('round-trips through the encoder (the mock engine uses it)', () => {
    for (const m of expected.messages) {
      const back = decodeTelemetryFrames(encodeTelemetryFrames(m));
      expect(back).toEqual(m);
    }
  });
});
