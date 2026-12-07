/**
 * Grain texture for glass surfaces (07 §7.2 layer 3, `tokens.noise`).
 *
 * The spec calls for a 128 px tiled blue-noise PNG. Rather than committing a
 * binary, the texture is generated deterministically from `tokens.noise.seed`:
 * seeded white noise, high-pass filtered against its wrapped 5×5 box blur (which
 * removes the low frequencies that read as blotches — the defining property of
 * blue noise for dithering), normalised to mid-grey ± amplitude and encoded as
 * an 8-bit greyscale PNG data URI. Wrap-around filtering keeps it seamless when
 * tiled. The URI is computed when `tokens.css.ts` is evaluated at build time,
 * so the shipped CSS is static and screenshots are reproducible.
 *
 * Pure and environment-agnostic (no zlib/Buffer/canvas): the PNG uses stored
 * (uncompressed) deflate blocks.
 */

/** mulberry32: small, fast, well-distributed 32-bit PRNG. */
export function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Tileable high-passed noise: `size × size` bytes centred on 128. Grey 128 is
 * neutral under `mix-blend-mode: overlay`, so the texture adds grain without
 * shifting the panel's mean colour.
 */
export function grainPixels(size: number, seed: number, amplitude = 110): Uint8Array {
  const rand = mulberry32(seed);
  const white = new Float64Array(size * size);
  for (let i = 0; i < white.length; i += 1) white[i] = rand();

  const radius = 2;
  const at = (x: number, y: number): number => white[((y + size) % size) * size + ((x + size) % size)] ?? 0;
  const high = new Float64Array(size * size);
  let maxAbs = 0;
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      let sum = 0;
      for (let dy = -radius; dy <= radius; dy += 1)
        for (let dx = -radius; dx <= radius; dx += 1) sum += at(x + dx, y + dy);
      const v = at(x, y) - sum / ((2 * radius + 1) * (2 * radius + 1));
      high[y * size + x] = v;
      maxAbs = Math.max(maxAbs, Math.abs(v));
    }
  }
  const out = new Uint8Array(size * size);
  const k = maxAbs === 0 ? 0 : amplitude / maxAbs;
  for (let i = 0; i < out.length; i += 1) out[i] = Math.round(128 + (high[i] ?? 0) * k);
  return out;
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

export function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (const b of bytes) c = (CRC_TABLE[(c ^ b) & 0xff] ?? 0) ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function adler32(bytes: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (const byte of bytes) {
    a = (a + byte) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}

/** zlib stream made of stored (uncompressed) deflate blocks. */
function zlibStored(data: Uint8Array): Uint8Array {
  const blocks = Math.max(1, Math.ceil(data.length / 65535));
  const out = new Uint8Array(2 + blocks * 5 + data.length + 4);
  out[0] = 0x78;
  out[1] = 0x01;
  let o = 2;
  for (let i = 0; i < blocks; i += 1) {
    const chunk = data.subarray(i * 65535, Math.min(data.length, (i + 1) * 65535));
    out[o] = i === blocks - 1 ? 1 : 0;
    out[o + 1] = chunk.length & 0xff;
    out[o + 2] = chunk.length >>> 8;
    out[o + 3] = ~chunk.length & 0xff;
    out[o + 4] = (~chunk.length >>> 8) & 0xff;
    out.set(chunk, o + 5);
    o += 5 + chunk.length;
  }
  const adler = adler32(data);
  out[o] = adler >>> 24;
  out[o + 1] = (adler >>> 16) & 0xff;
  out[o + 2] = (adler >>> 8) & 0xff;
  out[o + 3] = adler & 0xff;
  return out;
}

function u32(n: number): Uint8Array {
  return Uint8Array.of(n >>> 24, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff);
}

function chunk(type: string, data: Uint8Array): Uint8Array {
  const typeBytes = Uint8Array.from(type, (ch) => ch.charCodeAt(0));
  const body = new Uint8Array(typeBytes.length + data.length);
  body.set(typeBytes);
  body.set(data, typeBytes.length);
  const out = new Uint8Array(12 + data.length);
  out.set(u32(data.length));
  out.set(body, 4);
  out.set(u32(crc32(body)), 8 + data.length);
  return out;
}

/** 8-bit greyscale PNG (colour type 0) for a `width × height` pixel array. */
export function encodeGreyPng(pixels: Uint8Array, width: number, height: number): Uint8Array {
  if (pixels.length !== width * height) throw new Error('pixel count does not match dimensions');
  const raw = new Uint8Array(height * (width + 1));
  for (let y = 0; y < height; y += 1) {
    raw[y * (width + 1)] = 0; // filter: none
    raw.set(pixels.subarray(y * width, (y + 1) * width), y * (width + 1) + 1);
  }
  const ihdr = new Uint8Array(13);
  ihdr.set(u32(width), 0);
  ihdr.set(u32(height), 4);
  ihdr[8] = 8; // bit depth
  ihdr[9] = 0; // greyscale
  const signature = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const parts = [signature, chunk('IHDR', ihdr), chunk('IDAT', zlibStored(raw)), chunk('IEND', new Uint8Array(0))];
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let o = 0;
  for (const p of parts) {
    out.set(p, o);
    o += p.length;
  }
  return out;
}

const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';

export function base64(bytes: Uint8Array): string {
  let out = '';
  for (let i = 0; i < bytes.length; i += 3) {
    const a = bytes[i] ?? 0;
    const b = bytes[i + 1];
    const c = bytes[i + 2];
    const n = (a << 16) | ((b ?? 0) << 8) | (c ?? 0);
    out += B64[(n >>> 18) & 63] ?? '';
    out += B64[(n >>> 12) & 63] ?? '';
    out += b === undefined ? '=' : (B64[(n >>> 6) & 63] ?? '');
    out += c === undefined ? '=' : (B64[n & 63] ?? '');
  }
  return out;
}

/** `data:image/png;base64,…` grain tile. */
export function grainDataUri(size: number, seed: number): string {
  return `data:image/png;base64,${base64(encodeGreyPng(grainPixels(size, seed), size, size))}`;
}
