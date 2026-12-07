/**
 * JSON values as they arrive in the Document mirror (untrusted until a reader
 * has checked them). Readers narrow `unknown`/`Json` into the typed views of
 * this module; they never cast.
 */

export type Json = null | boolean | number | string | readonly Json[] | { readonly [key: string]: Json };

/** A ULID-like entity id as the engine serialises it (canonical JSON string). */
export type EntityId = string;

/** `[x, y, z]` in metres (03 §3 axes: right-handed, Y up, +Z toward the audience). */
export type Vec3 = readonly [number, number, number];
export type Vec2 = readonly [number, number];
/** Unit quaternion `(x, y, z, w)`. */
export type Quat = readonly [number, number, number, number];
