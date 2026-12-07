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

/** Parses an LXPG blob (bounds-checked; never reads past `buf`). */
export function parseLxpg(_buf: ArrayBuffer): PixelGeometry | LxpgError {
  throw new Error('owner: stage agent');
}

/** The `fields` query value for a set of sections (`pos,emitter,flags,…`). */
export function lxpgFieldsQuery(_fields: readonly LxpgFieldName[]): string {
  throw new Error('owner: stage agent');
}
