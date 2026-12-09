/**
 * Node card metrics shared by `nodeGeometry` (wires, hit tests, minimap) and
 * the card CSS, so geometry never has to be measured from the DOM. No imports:
 * the `*.css.ts` files evaluate it at build time.
 *
 * Owner: canvas agent.
 */

/** Card metrics (px at zoom 1); the card CSS reads the same values. */
export const NODE_METRICS = {
  width: 216,
  header: 30,
  portRow: 22,
  paramRow: 22,
  thumbnail: { w: 192, h: 108 },
  padding: 8,
  compactWidth: 168,
} as const;

/** Height of the scalar/colour preview strip (px at zoom 1). */
export const SCALAR_STRIP_H = 28;

/** Diameter of a reroute dot. */
export const REROUTE_SIZE = 12;

/** The minimap's floating panel and its inset from the canvas's right and bottom edges (px). */
export const MINIMAP_BOX = { w: 200, h: 132, inset: 12 } as const;
