/**
 * `LXPG` pixel-geometry blobs (07 §5.3, R2; `lux-api::lxpg`), version 1, plus
 * the M1c sections (docs/dev/M1c-frontend.md §5 B2). Little-endian:
 *
 * | Offset | Content |
 * |---|---|
 * | 0 | magic `LXPG`, u16 version = 1, u16 flags ({@link LxpgField}) |
 * | 8 | u64 topo_version, u64 geom_version, u32 len, u32 emitter_count |
 * | 32 | `f32[len×3]` world positions if `pos` |
 * | … | `f32[len×3]` prop-local positions if `pos_local` |
 * | … | `u32[len]` emitter index if `emitter` |
 * | … | `u8[len]` pixel flags if `flags` (padded to 4 bytes when later sections follow) |
 * | … | `u32[len]` prop-local wire node if `node` (B2) |
 * | … | `u32[len×2]` native buffer cell if `native_xy` (B2) |
 * | … | `f32[len×2]` canvas uv if `uv` (B2; NaN = not a member) |
 * | … | emitter table, always: `emitter_count × {u32 first, u32 len, f32 bulb_m, u32 color_rgb, u32 kind}` |
 *
 * Parsing is zero-copy: the typed arrays view the received buffer (transferred
 * to the viewport worker), so a 1 M-pixel blob is never copied in JS.
 *
 * Owner: stage agent.
 */

export const LXPG_MAGIC = 'LXPG';
export const LXPG_VERSION = 1;
export const LXPG_HEADER_LEN = 32;
export const LXPG_EMITTER_ENTRY_LEN = 20;

/** Section bits of the header `flags` (values fixed by `lux_api::lxpg::LxpgFields`). */
export const LxpgField = {
  pos: 1 << 0,
  emitter: 1 << 1,
  flags: 1 << 2,
  posLocal: 1 << 3,
  node: 1 << 4,
  nativeXy: 1 << 5,
  uv: 1 << 6,
} as const;
export type LxpgFieldName = keyof typeof LxpgField;

export interface LxpgEmitter {
  readonly first: number;
  readonly len: number;
  readonly bulbM: number;
  readonly colorRgb: number;
  readonly kind: number;
}

export interface PixelGeometry {
  readonly topoVersion: bigint;
  readonly geomVersion: bigint;
  readonly len: number;
  readonly pos: Float32Array | null;
  readonly posLocal: Float32Array | null;
  readonly emitter: Uint32Array | null;
  readonly flags: Uint8Array | null;
  readonly node: Uint32Array | null;
  readonly nativeXy: Uint32Array | null;
  readonly uv: Float32Array | null;
  readonly emitters: readonly LxpgEmitter[];
}

export type LxpgError =
  | { readonly kind: 'bad_magic' }
  | { readonly kind: 'unsupported_version'; readonly version: number }
  | { readonly kind: 'truncated'; readonly need: number; readonly have: number };

function isError(v: unknown): v is LxpgError {
  return typeof v === 'object' && v !== null && 'kind' in v;
}

/** True when `parseLxpg` returned an error. */
export function isLxpgError(v: PixelGeometry | LxpgError): v is LxpgError {
  return isError(v);
}

/**
 * Typed view over `buf` at `offset`; copies only when the offset is not
 * aligned for the element size (a writer without the B2 padding rule).
 */
function view<T extends Float32Array | Uint32Array>(
  ctor: { new (b: ArrayBuffer, o: number, l: number): T; new (l: number): T; readonly BYTES_PER_ELEMENT: number },
  buf: ArrayBuffer,
  offset: number,
  count: number,
): T {
  if (offset % ctor.BYTES_PER_ELEMENT === 0) return new ctor(buf, offset, count);
  const out = new ctor(count);
  new Uint8Array(out.buffer).set(new Uint8Array(buf, offset, count * ctor.BYTES_PER_ELEMENT));
  return out;
}

/** Parses an LXPG blob (bounds-checked; never reads past `buf`). */
export function parseLxpg(buf: ArrayBuffer): PixelGeometry | LxpgError {
  if (buf.byteLength < LXPG_HEADER_LEN) return { kind: 'truncated', need: LXPG_HEADER_LEN, have: buf.byteLength };
  const dv = new DataView(buf);
  const magic = String.fromCharCode(dv.getUint8(0), dv.getUint8(1), dv.getUint8(2), dv.getUint8(3));
  if (magic !== LXPG_MAGIC) return { kind: 'bad_magic' };
  const version = dv.getUint16(4, true);
  if (version !== LXPG_VERSION) return { kind: 'unsupported_version', version };
  const flags = dv.getUint16(6, true);
  const topoVersion = dv.getBigUint64(8, true);
  const geomVersion = dv.getBigUint64(16, true);
  const len = dv.getUint32(24, true);
  const emitterCount = dv.getUint32(28, true);
  const has = (f: number): boolean => (flags & f) !== 0;
  const later = LxpgField.node | LxpgField.nativeXy | LxpgField.uv;
  // Total size first, so no section reads past the end.
  let need = LXPG_HEADER_LEN;
  if (has(LxpgField.pos)) need += len * 12;
  if (has(LxpgField.posLocal)) need += len * 12;
  if (has(LxpgField.emitter)) need += len * 4;
  if (has(LxpgField.flags)) need += len;
  if (has(LxpgField.flags) && (flags & later) !== 0) need = (need + 3) & ~3;
  if (has(LxpgField.node)) need += len * 4;
  if (has(LxpgField.nativeXy)) need += len * 8;
  if (has(LxpgField.uv)) need += len * 8;
  need += emitterCount * LXPG_EMITTER_ENTRY_LEN;
  if (buf.byteLength < need) return { kind: 'truncated', need, have: buf.byteLength };

  let o = LXPG_HEADER_LEN;
  const take = <T extends Float32Array | Uint32Array>(
    f: number,
    ctor: { new (b: ArrayBuffer, o: number, l: number): T; new (l: number): T; readonly BYTES_PER_ELEMENT: number },
    perPixel: number,
  ): T | null => {
    if (!has(f)) return null;
    const v = view(ctor, buf, o, len * perPixel);
    o += len * perPixel * ctor.BYTES_PER_ELEMENT;
    return v;
  };
  const pos = take(LxpgField.pos, Float32Array, 3);
  const posLocal = take(LxpgField.posLocal, Float32Array, 3);
  const emitter = take(LxpgField.emitter, Uint32Array, 1);
  let pixelFlags: Uint8Array | null = null;
  if (has(LxpgField.flags)) {
    pixelFlags = new Uint8Array(buf, o, len);
    o += len;
    if ((flags & later) !== 0) o = (o + 3) & ~3;
  }
  const node = take(LxpgField.node, Uint32Array, 1);
  const nativeXy = take(LxpgField.nativeXy, Uint32Array, 2);
  const uv = take(LxpgField.uv, Float32Array, 2);
  const emitters: LxpgEmitter[] = [];
  for (let i = 0; i < emitterCount; i += 1, o += LXPG_EMITTER_ENTRY_LEN) {
    emitters.push({
      first: dv.getUint32(o, true),
      len: dv.getUint32(o + 4, true),
      bulbM: dv.getFloat32(o + 8, true),
      colorRgb: dv.getUint32(o + 12, true),
      kind: dv.getUint32(o + 16, true),
    });
  }
  return { topoVersion, geomVersion, len, pos, posLocal, emitter, flags: pixelFlags, node, nativeXy, uv, emitters };
}

/** Pixel flag bits (`lux_stage::PixelFlags`). */
export const PixelFlag = { interpolated: 1, fixtureCell: 2, lowConfidence: 4, duplicatePos: 8 } as const;

/** Writes an LXPG blob (synthetic stages, the mock engine and tests); the inverse of {@link parseLxpg}. */
export function encodeLxpg(g: {
  readonly topo: bigint;
  readonly geom: bigint;
  readonly pos: Float32Array;
  readonly emitter: Uint32Array;
  readonly flags?: Uint8Array;
  readonly emitters: readonly LxpgEmitter[];
}): ArrayBuffer {
  const len = g.emitter.length;
  const fields = LxpgField.pos | LxpgField.emitter | LxpgField.flags;
  const size = LXPG_HEADER_LEN + len * 12 + len * 4 + len + g.emitters.length * LXPG_EMITTER_ENTRY_LEN;
  const buf = new ArrayBuffer(size);
  const dv = new DataView(buf);
  for (let i = 0; i < 4; i += 1) dv.setUint8(i, LXPG_MAGIC.charCodeAt(i));
  dv.setUint16(4, LXPG_VERSION, true);
  dv.setUint16(6, fields, true);
  dv.setBigUint64(8, g.topo, true);
  dv.setBigUint64(16, g.geom, true);
  dv.setUint32(24, len, true);
  dv.setUint32(28, g.emitters.length, true);
  let o = LXPG_HEADER_LEN;
  new Float32Array(buf, o, len * 3).set(g.pos.subarray(0, len * 3));
  o += len * 12;
  new Uint32Array(buf, o, len).set(g.emitter);
  o += len * 4;
  if (g.flags !== undefined) new Uint8Array(buf, o, len).set(g.flags.subarray(0, len));
  o += len;
  for (const e of g.emitters) {
    dv.setUint32(o, e.first, true);
    dv.setUint32(o + 4, e.len, true);
    dv.setFloat32(o + 8, e.bulbM, true);
    dv.setUint32(o + 12, e.colorRgb, true);
    dv.setUint32(o + 16, e.kind, true);
    o += LXPG_EMITTER_ENTRY_LEN;
  }
  return buf;
}

const QUERY_NAMES: Readonly<Record<LxpgFieldName, string>> = {
  pos: 'pos',
  emitter: 'emitter',
  flags: 'flags',
  posLocal: 'pos_local',
  node: 'node',
  nativeXy: 'native_xy',
  uv: 'uv',
};

/** The `fields` query value for a set of sections (`pos,emitter,flags,…`), in header bit order. */
export function lxpgFieldsQuery(fields: readonly LxpgFieldName[]): string {
  const set = new Set(fields);
  return (Object.keys(LxpgField) as LxpgFieldName[])
    .sort((a, b) => LxpgField[a] - LxpgField[b])
    .filter((f) => set.has(f))
    .map((f) => QUERY_NAMES[f])
    .join(',');
}
