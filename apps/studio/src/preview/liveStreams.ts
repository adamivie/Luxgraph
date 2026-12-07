/**
 * Decoders for the small live-value streams (01 §10.8): `values`, `meters`,
 * `audio`. They read straight from the payload bytes into caller-owned
 * storage (07 §5.4: "DataView reads into LiveBus arrays") without allocating.
 */

import { readF32, readU16, readU32 } from './lxb1';

/** High bit of a `values` slot id: a vector entry with 4 × f32 follows. */
export const VALUES_VECTOR_BIT = 0x8000_0000;

export type LivePayloadError = 'short' | 'truncated' | 'trailing';

/** Receives decoded `values` entries. */
export interface ValuesSink {
  scalar(slot: number, value: number): void;
  vector(slot: number, x: number, y: number, z: number, w: number): void;
}

/**
 * Decodes a `values` payload: `u32 count`, then `count` entries of either
 * `(u32 slot, f32 v)` or `(u32 slot | 0x8000_0000, 4 × f32)`. All entries are
 * validated before any is delivered, so a truncated payload is never
 * partially applied. Returns the entry count, or an error.
 */
export function decodeValues(
  bytes: Uint8Array,
  offset: number,
  length: number,
  sink: ValuesSink,
): number | LivePayloadError {
  if (length < 4) return 'short';
  const end = offset + length;
  const count = readU32(bytes, offset);
  // Validation pass.
  let p = offset + 4;
  for (let i = 0; i < count; i++) {
    if (p + 8 > end) return 'truncated';
    const raw = readU32(bytes, p);
    p += (raw & VALUES_VECTOR_BIT) !== 0 ? 20 : 8;
    if (p > end) return 'truncated';
  }
  if (p !== end) return 'trailing';
  // Delivery pass.
  p = offset + 4;
  for (let i = 0; i < count; i++) {
    const raw = readU32(bytes, p);
    if ((raw & VALUES_VECTOR_BIT) !== 0) {
      sink.vector(
        (raw & ~VALUES_VECTOR_BIT) >>> 0,
        readF32(bytes, p + 4),
        readF32(bytes, p + 8),
        readF32(bytes, p + 12),
        readF32(bytes, p + 16),
      );
      p += 20;
    } else {
      sink.scalar(raw, readF32(bytes, p + 4));
      p += 8;
    }
  }
  return count;
}

/**
 * Decodes a `meters` payload (`f32[]` in the per-epoch `meters.layout` order)
 * into `out`. Returns the number of values, or an error if the payload is not
 * a whole number of f32s or does not fit `out`.
 */
export function decodeMeters(
  bytes: Uint8Array,
  offset: number,
  length: number,
  out: Float32Array,
): number | LivePayloadError {
  if (length % 4 !== 0) return 'trailing';
  const n = length / 4;
  if (n > out.length) return 'truncated';
  for (let i = 0; i < n; i++) out[i] = readF32(bytes, offset + i * 4);
  return n;
}

/** Audio features (01 §10.8 `audio`): `u16 bands, f32 rms, f32 onset, f32 beat_phase, f32 bpm, f32[bands]`. */
export interface AudioFeatures {
  rms: number;
  onset: number;
  beatPhase: number;
  bpm: number;
  /** Band energies; `bandCount` entries are valid. */
  bands: Float32Array;
  bandCount: number;
}

export function createAudioFeatures(maxBands = 64): AudioFeatures {
  return { rms: 0, onset: 0, beatPhase: 0, bpm: 0, bands: new Float32Array(maxBands), bandCount: 0 };
}

export function decodeAudio(
  bytes: Uint8Array,
  offset: number,
  length: number,
  out: AudioFeatures,
): LivePayloadError | null {
  if (length < 18) return 'short';
  const bands = readU16(bytes, offset);
  const need = 18 + bands * 4;
  if (length < need) return 'truncated';
  if (length > need) return 'trailing';
  if (bands > out.bands.length) out.bands = new Float32Array(bands);
  out.rms = readF32(bytes, offset + 2);
  out.onset = readF32(bytes, offset + 6);
  out.beatPhase = readF32(bytes, offset + 10);
  out.bpm = readF32(bytes, offset + 14);
  for (let i = 0; i < bands; i++) out.bands[i] = readF32(bytes, offset + 18 + i * 4);
  out.bandCount = bands;
  return null;
}
