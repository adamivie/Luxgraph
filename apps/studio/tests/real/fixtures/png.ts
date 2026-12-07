/**
 * Minimal PNG reader for the frames `lux-recv --png` writes: 8-bit RGB
 * (colour type 2) or RGBA (6), non-interlaced, any number of IDAT chunks, all
 * five scanline filters (PNG spec §9). Anything else is rejected, so a format
 * change in the receiver fails loudly instead of being misread.
 */

import { inflateSync } from 'node:zlib';

const SIGNATURE = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

export interface RgbImage {
  readonly width: number;
  readonly height: number;
  /** `width × height × 3` bytes (alpha dropped). */
  readonly rgb: Uint8Array;
}

function paeth(a: number, b: number, c: number): number {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  if (pa <= pb && pa <= pc) return a;
  return pb <= pc ? b : c;
}

export function decodePng(file: Uint8Array): RgbImage {
  if (file.length < 8 || SIGNATURE.some((b, i) => file[i] !== b)) throw new Error('not a PNG file');
  const view = new DataView(file.buffer, file.byteOffset, file.byteLength);
  let at = 8;
  let width = 0;
  let height = 0;
  let channels = 0;
  const idat: Uint8Array[] = [];
  let ended = false;
  while (at + 12 <= file.length && !ended) {
    const len = view.getUint32(at);
    const type = String.fromCharCode(...file.subarray(at + 4, at + 8));
    const data = file.subarray(at + 8, at + 8 + len);
    if (data.length !== len) throw new Error(`truncated ${type} chunk`);
    switch (type) {
      case 'IHDR': {
        width = view.getUint32(at + 8);
        height = view.getUint32(at + 12);
        const [depth, colour, , , interlace] = data.subarray(8, 13);
        if (depth !== 8 || interlace !== 0)
          throw new Error(`unsupported PNG: depth ${String(depth)}, interlace ${String(interlace)}`);
        if (colour === 2) channels = 3;
        else if (colour === 6) channels = 4;
        else throw new Error(`unsupported PNG colour type ${String(colour)}`);
        break;
      }
      case 'IDAT':
        idat.push(data);
        break;
      case 'IEND':
        ended = true;
        break;
      default:
        break;
    }
    at += 12 + len;
  }
  if (!ended) throw new Error('PNG without IEND (still being written?)');
  if (channels === 0) throw new Error('PNG without IHDR');
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  if (raw.length !== height * (stride + 1)) throw new Error('PNG image data has the wrong size');
  const pixels = new Uint8Array(height * stride);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)] ?? -1;
    const src = y * (stride + 1) + 1;
    const row = y * stride;
    for (let x = 0; x < stride; x++) {
      const v = raw[src + x] ?? 0;
      const a = x >= channels ? (pixels[row + x - channels] ?? 0) : 0;
      const b = y > 0 ? (pixels[row - stride + x] ?? 0) : 0;
      const c = x >= channels && y > 0 ? (pixels[row - stride + x - channels] ?? 0) : 0;
      let out: number;
      switch (filter) {
        case 0:
          out = v;
          break;
        case 1:
          out = v + a;
          break;
        case 2:
          out = v + b;
          break;
        case 3:
          out = v + ((a + b) >> 1);
          break;
        case 4:
          out = v + paeth(a, b, c);
          break;
        default:
          throw new Error(`bad PNG filter ${String(filter)} on row ${String(y)}`);
      }
      pixels[row + x] = out & 0xff;
    }
  }
  if (channels === 3) return { width, height, rgb: pixels };
  const rgb = new Uint8Array(width * height * 3);
  for (let i = 0, j = 0; i < pixels.length; i += 4, j += 3) {
    rgb[j] = pixels[i] ?? 0;
    rgb[j + 1] = pixels[i + 1] ?? 0;
    rgb[j + 2] = pixels[i + 2] ?? 0;
  }
  return { width, height, rgb };
}
