/**
 * LXBM buffer maps (B5 `stage.buffer_map`, `lux-api` `encode_lxbm`): the
 * buffer a prop, group or subprop renders into — its size and the cell of
 * each member pixel, in buffer member order. Little-endian:
 * `"LXBM"`, `u32 w`, `u32 h`, `u32 count`, then `count × (u32 pixel, u16 x, u16 y)`.
 *
 * Owner: stage agent.
 */

export const LXBM_HEADER_LEN = 16;
export const LXBM_ENTRY_LEN = 8;

export interface BufferMap {
  readonly w: number;
  readonly h: number;
  /** Pixel index per member (buffer member order). */
  readonly pixel: Uint32Array;
  /** Cell x / y per member. */
  readonly x: Uint16Array;
  readonly y: Uint16Array;
}

export interface LxbmError {
  readonly error: 'short' | 'bad_magic' | 'length';
}

export function isLxbmError(v: BufferMap | LxbmError): v is LxbmError {
  return 'error' in v;
}

/** Decodes an LXBM blob; never throws. */
export function decodeLxbm(buf: ArrayBuffer): BufferMap | LxbmError {
  if (buf.byteLength < LXBM_HEADER_LEN) return { error: 'short' };
  const dv = new DataView(buf);
  if (dv.getUint8(0) !== 0x4c || dv.getUint8(1) !== 0x58 || dv.getUint8(2) !== 0x42 || dv.getUint8(3) !== 0x4d)
    return { error: 'bad_magic' };
  const w = dv.getUint32(4, true);
  const h = dv.getUint32(8, true);
  const count = dv.getUint32(12, true);
  if (buf.byteLength !== LXBM_HEADER_LEN + count * LXBM_ENTRY_LEN) return { error: 'length' };
  const pixel = new Uint32Array(count);
  const x = new Uint16Array(count);
  const y = new Uint16Array(count);
  for (let i = 0; i < count; i += 1) {
    const at = LXBM_HEADER_LEN + i * LXBM_ENTRY_LEN;
    pixel[i] = dv.getUint32(at, true);
    x[i] = dv.getUint16(at + 4, true);
    y[i] = dv.getUint16(at + 6, true);
  }
  return { w, h, pixel, x, y };
}

/** Encodes an LXBM blob (tests and the mock engine; the engine is the producer). */
export function encodeLxbm(w: number, h: number, cells: readonly (readonly [number, number, number])[]): ArrayBuffer {
  const buf = new ArrayBuffer(LXBM_HEADER_LEN + cells.length * LXBM_ENTRY_LEN);
  const dv = new DataView(buf);
  [0x4c, 0x58, 0x42, 0x4d].forEach((b, i) => {
    dv.setUint8(i, b);
  });
  dv.setUint32(4, w, true);
  dv.setUint32(8, h, true);
  dv.setUint32(12, cells.length, true);
  cells.forEach(([px, cx, cy], i) => {
    const at = LXBM_HEADER_LEN + i * LXBM_ENTRY_LEN;
    dv.setUint32(at, px, true);
    dv.setUint16(at + 4, Math.min(0xffff, cx), true);
    dv.setUint16(at + 6, Math.min(0xffff, cy), true);
  });
  return buf;
}
