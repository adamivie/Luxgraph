/**
 * `node_tap` payload parsing (01 §10.8, `lux_api::stream::image`): the 6-byte
 * image sub-header `{w u16 LE, h u16 LE, codec u8, quality u8}` then raw
 * texels — codec 1 = sRGB8 RGBA (straight alpha, 0 where no stage pixel
 * falls), codec 16 = linear f32×4 LE (scalar previews: 1×1). Every frame is a
 * keyframe. Compressed codecs (JPEG/WebP/H.264) are M3+ and not produced by
 * the engine yet; they are reported as `codec` errors.
 *
 * Owner: panels agent.
 */

export const IMAGE_HEADER_LEN = 6;
export const CODEC_RGBA8 = 1;
export const CODEC_RGBA_F32 = 16;

export type TapImage =
  | { readonly kind: 'rgba8'; readonly w: number; readonly h: number; readonly texels: Uint8ClampedArray }
  | { readonly kind: 'scalar'; readonly value: readonly [number, number, number, number] };

export type TapImageError =
  | { readonly kind: 'short' }
  | { readonly kind: 'codec'; readonly codec: number }
  | { readonly kind: 'size'; readonly expected: number; readonly got: number };

export function isTapImageError(v: TapImage | TapImageError): v is TapImageError {
  return v.kind === 'short' || v.kind === 'codec' || v.kind === 'size';
}

/** Parses a reassembled kind-3 payload (after the LXB1 header). Texels are copied (the input buffer may be reused). */
export function parseTapImage(payload: Uint8Array): TapImage | TapImageError {
  if (payload.byteLength < IMAGE_HEADER_LEN) return { kind: 'short' };
  const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
  const w = view.getUint16(0, true);
  const h = view.getUint16(2, true);
  const codec = view.getUint8(4);
  const body = payload.byteLength - IMAGE_HEADER_LEN;
  switch (codec) {
    case CODEC_RGBA8: {
      const expected = w * h * 4;
      if (body !== expected) return { kind: 'size', expected, got: body };
      if (w === 0 || h === 0) return { kind: 'size', expected: 4, got: body };
      const texels = new Uint8ClampedArray(expected);
      texels.set(payload.subarray(IMAGE_HEADER_LEN));
      return { kind: 'rgba8', w, h, texels };
    }
    case CODEC_RGBA_F32: {
      const expected = w * h * 16;
      if (body !== expected || w * h < 1) return { kind: 'size', expected: Math.max(16, expected), got: body };
      const f = (i: number): number => {
        const v = view.getFloat32(IMAGE_HEADER_LEN + i * 4, true);
        return Number.isFinite(v) ? v : 0;
      };
      return { kind: 'scalar', value: [f(0), f(1), f(2), f(3)] };
    }
    default:
      return { kind: 'codec', codec };
  }
}

/** Encodes a tap image payload (mock engine, tests, persisted snapshots). */
export function encodeTapImage(image: TapImage): Uint8Array {
  if (image.kind === 'rgba8') {
    const out = new Uint8Array(IMAGE_HEADER_LEN + image.texels.byteLength);
    const view = new DataView(out.buffer);
    view.setUint16(0, image.w, true);
    view.setUint16(2, image.h, true);
    view.setUint8(4, CODEC_RGBA8);
    view.setUint8(5, 0);
    out.set(image.texels, IMAGE_HEADER_LEN);
    return out;
  }
  const out = new Uint8Array(IMAGE_HEADER_LEN + 16);
  const view = new DataView(out.buffer);
  view.setUint16(0, 1, true);
  view.setUint16(2, 1, true);
  view.setUint8(4, CODEC_RGBA_F32);
  image.value.forEach((v, i) => {
    view.setFloat32(IMAGE_HEADER_LEN + i * 4, v, true);
  });
  return out;
}

/** Mean display luminance (Rec. 709 on sRGB8, alpha-weighted) of an image, 0..1: drives the card's glow (07 §7.4). */
export function imageLuminance(image: Extract<TapImage, { kind: 'rgba8' }>): number {
  const t = image.texels;
  const n = image.w * image.h;
  if (n === 0) return 0;
  // Sample at most ~4 096 texels: luminance is a glow intensity, not a measurement.
  const stride = Math.max(1, Math.floor(n / 4096));
  let sum = 0;
  let count = 0;
  for (let i = 0; i < n; i += stride) {
    const o = i * 4;
    const a = (t[o + 3] ?? 0) / 255;
    sum += ((0.2126 * (t[o] ?? 0) + 0.7152 * (t[o + 1] ?? 0) + 0.0722 * (t[o + 2] ?? 0)) / 255) * a;
    count++;
  }
  return sum / count;
}
