/**
 * `node_tap` payload parsing (01 §10.8, `lux_api::stream::image`): the 6-byte
 * image sub-header `{w u16, h u16, codec u8, quality u8}` then raw texels —
 * codec 1 = sRGB8 RGBA (straight alpha, 0 where no stage pixel falls), codec
 * 16 = linear f32×4 (scalar previews: 1×1). Every frame is a keyframe.
 *
 * Owner: panels agent.
 */

export const IMAGE_HEADER_LEN = 6;

export type TapImage =
  | { readonly kind: 'rgba8'; readonly w: number; readonly h: number; readonly texels: Uint8ClampedArray }
  | { readonly kind: 'scalar'; readonly value: readonly [number, number, number, number] };

export type TapImageError =
  | { readonly kind: 'short' }
  | { readonly kind: 'codec'; readonly codec: number }
  | { readonly kind: 'size'; readonly expected: number; readonly got: number };

/** Parses a reassembled kind-3 payload (after the LXB1 header). */
export function parseTapImage(_payload: Uint8Array): TapImage | TapImageError {
  throw new Error('owner: panels agent');
}
