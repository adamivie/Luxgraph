/**
 * Port types for the node editor (02 §3, 07 §8.3–§8.4): parsing of the
 * `PortType` / `PortTypeSpec` JSON the engine sends (`graph.types`,
 * descriptors), the port-colour / shape table, and the drop classification
 * from the generated `plan_conversion` matrix (`@/gen/compat` `PLAN`).
 *
 * Compatibility is decided client-side for instant highlighting; the engine
 * stays authoritative (a mismatch shows up in `graph.diagnostics`, 07 §8.4).
 *
 * Owner: canvas agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type AutoConverterName, type ConversionPlan, type PortTypeName } from '@/gen/compat';

import { type EntityId, type Json } from '../json';

/** `Elem` of a Field / PixelSignal. */
export type Elem = 'Scalar' | 'Vec2' | 'Vec3' | 'Color';

/** A concrete port type as `compat.ts` names it (`'Field<Color>'`, `'Frame'`, …). */
export type PortType = PortTypeName;

/** `TypeClass` of a type variable (02 §3.4). */
export type TypeClass = 'Numeric' | 'Elem' | 'Spatial' | 'Pointwise' | 'ControlAny' | 'Any';

/** `PortTypeSpec` (what a descriptor or interface declares before inference). */
export type PortTypeSpec =
  | { readonly kind: 'exact'; readonly type: PortType }
  | { readonly kind: 'var'; readonly id: number; readonly class: TypeClass }
  | { readonly kind: 'lifted'; readonly id: number; readonly elemClass: TypeClass };

/** Parses `PortType` JSON (`"Frame"`, `{"Field": "Color"}`, …); null when unknown. */
export function parsePortType(_json: unknown): PortType | null {
  throw new Error('owner: canvas agent');
}

/** Parses `PortTypeSpec` JSON (`{"Exact": …}`, `{"Var": {id, class}}`, `{"Lifted": {id, elem_class}}`). */
export function parsePortTypeSpec(_json: unknown): PortTypeSpec | null {
  throw new Error('owner: canvas agent');
}

/** The concrete types a spec admits (a `Var`/`Lifted` class expanded over the M1 type set). */
export function admittedTypes(_spec: PortTypeSpec): readonly PortType[] {
  throw new Error('owner: canvas agent');
}

/** `tokens.color.port` key of a port type (07 §8.3). */
export type PortColorKey =
  | 'Frame'
  | 'Texture'
  | 'Field'
  | 'PixelSignal'
  | 'Scalar'
  | 'Int'
  | 'Bool'
  | 'Vec'
  | 'Color'
  | 'Trigger'
  | 'AudioFeatures'
  | 'Selection'
  | 'Geometry';

/** Port glyph shape (07 §8.3 a11y column: never colour alone). */
export type PortShape =
  | 'rounded-square'
  | 'square'
  | 'circle-dot'
  | 'circle-bar'
  | 'circle-small'
  | 'square-small'
  | 'diamond-small'
  | 'circle-ticks'
  | 'circle-ring'
  | 'diamond'
  | 'wave'
  | 'hexagon'
  | 'triangle';

/** Wire stroke class (07 §8.3 wire style column). */
export type WireStyle = 'thick' | 'medium' | 'thin' | 'thin-dashed' | 'thin-dotted';

export interface PortLook {
  readonly color: PortColorKey;
  readonly shape: PortShape;
  readonly wire: WireStyle;
  /** Element suffix label (`·C`, `·S`, `·2`, `·3`) for Field / PixelSignal, else ''. */
  readonly suffix: string;
  /** Spoken name ("field of colour") for accessible names. */
  readonly spoken: string;
}

/** Colour, shape and wire style of a resolved port type; `null` = unresolved (grey "?", E0202). */
export function portLook(_type: PortType | null): PortLook {
  throw new Error('owner: canvas agent');
}

/**
 * Drop class of a wire `from → to` (07 §8.4, 02 §3.5 legend):
 * `exact` (`=`), `promote` (`↑`), `auto` (`A:` converter chain, glyph shown),
 * `explicit` (`E:` offered on drop, never silent), `none` (`✗`, with the
 * engine's reason code).
 */
export type DropClass =
  | { readonly kind: 'exact' }
  | { readonly kind: 'promote' }
  | { readonly kind: 'auto'; readonly chain: readonly AutoConverterName[]; readonly promote: boolean }
  | { readonly kind: 'explicit'; readonly nodeType: string; readonly label: string }
  | { readonly kind: 'none'; readonly code: 'E0201' | 'E0202' | 'E0301'; readonly message: string };

/** The generated plan of `from → to` (`E0201` when the matrix has no entry). */
export function planOf(
  _from: PortType,
  _to: PortType,
): ConversionPlan | { readonly ok: false; readonly code: 'E0201'; readonly message: string } {
  throw new Error('owner: canvas agent');
}

/**
 * Classifies a drop. `from`/`to` are resolved types when the engine reported
 * them (`graph.types`), else the best match among the spec's admitted types
 * (a polymorphic port accepts whatever class gives the best drop). Explicit
 * converters (02 §3.5 `E:` cells: reductions, probes) come from the catalogue
 * entries the editor knows how to insert.
 */
export function classifyDrop(_from: PortTypeSpec | PortType, _to: PortTypeSpec | PortType): DropClass {
  throw new Error('owner: canvas agent');
}

/** The converter glyph text of a chain (`▦`, `◐▦`), for the wire label and the drop preview. */
export function chainGlyph(_chain: readonly AutoConverterName[]): string {
  throw new Error('owner: canvas agent');
}

/** `graph.types` result indexed by `(node, dir, port)`. */
export interface ResolvedTypes {
  readonly epoch: number;
  readonly get: (node: EntityId, dir: 'in' | 'out', port: string) => ResolvedPort | undefined;
}

export interface ResolvedPort {
  readonly type: PortType | null;
  readonly rate: 'compile' | 'control' | 'render';
  /** Frames of latency (07 §8.3 rate badge when > 0). */
  readonly latency: number;
}

/** Indexes a `GraphTypesResult` (`ports[]`, `resolved` as `PortType` JSON). */
export function indexResolvedTypes(_result: {
  readonly epoch: number;
  readonly ports: readonly Json[] | readonly unknown[];
}): ResolvedTypes {
  throw new Error('owner: canvas agent');
}
