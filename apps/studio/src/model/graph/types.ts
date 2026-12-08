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

import { AUTO_CONVERTERS, type AutoConverterName, type ConversionPlan, PLAN, type PortTypeName } from '@/gen/compat';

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
export function parsePortType(json: unknown): PortType | null {
  if (typeof json === 'string') return (SIMPLE_TYPES as readonly string[]).includes(json) ? (json as PortType) : null;
  if (typeof json !== 'object' || json === null || Array.isArray(json)) return null;
  const rec = json as Readonly<Record<string, unknown>>;
  const keys = Object.keys(rec);
  if (keys.length !== 1) return null;
  const tag = keys[0];
  const elem = rec[tag ?? ''];
  if ((tag !== 'Field' && tag !== 'PixelSignal') || !isElem(elem)) return null;
  return `${tag}<${elem}>`;
}

/** Parses `PortTypeSpec` JSON (`{"Exact": …}`, `{"Var": {id, class}}`, `{"Lifted": {id, elem_class}}`). */
export function parsePortTypeSpec(json: unknown): PortTypeSpec | null {
  if (typeof json !== 'object' || json === null || Array.isArray(json)) {
    const t = parsePortType(json);
    return t === null ? null : { kind: 'exact', type: t };
  }
  const rec = json as Readonly<Record<string, unknown>>;
  if ('Exact' in rec) {
    const t = parsePortType(rec['Exact']);
    return t === null ? null : { kind: 'exact', type: t };
  }
  const v = rec['Var'];
  if (typeof v === 'object' && v !== null && !Array.isArray(v)) {
    const r = v as Readonly<Record<string, unknown>>;
    if (typeof r['id'] === 'number' && isTypeClass(r['class'])) return { kind: 'var', id: r['id'], class: r['class'] };
    return null;
  }
  const l = rec['Lifted'];
  if (typeof l === 'object' && l !== null && !Array.isArray(l)) {
    const r = l as Readonly<Record<string, unknown>>;
    if (typeof r['id'] === 'number' && isTypeClass(r['elem_class']))
      return { kind: 'lifted', id: r['id'], elemClass: r['elem_class'] };
    return null;
  }
  const t = parsePortType(json);
  return t === null ? null : { kind: 'exact', type: t };
}

/** The concrete types a spec admits (a `Var`/`Lifted` class expanded over the M1 type set). */
export function admittedTypes(spec: PortTypeSpec): readonly PortType[] {
  switch (spec.kind) {
    case 'exact':
      return [spec.type];
    case 'var':
      return ALL_PORT_TYPES.filter((t) => classContains(spec.class, t));
    case 'lifted': {
      const elems = ELEMS.filter((e) => classContains(spec.elemClass, e));
      const out: PortType[] = [...elems];
      for (const e of elems) out.push(`Field<${e}>`, `PixelSignal<${e}>`);
      if (elems.includes('Color')) out.push('Frame');
      if (elems.includes('Scalar')) out.push('Selection');
      return ALL_PORT_TYPES.filter((t) => out.includes(t));
    }
  }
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
export function portLook(type: PortType | null): PortLook {
  if (type === null) return UNRESOLVED_LOOK;
  return LOOKS[type];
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
  | {
      readonly kind: 'explicit';
      readonly nodeType: string;
      readonly label: string;
      /** Input of the converter node the wire source feeds. */
      readonly inPort: string;
      /** Output of the converter node that feeds the wire target. */
      readonly outPort: string;
    }
  | { readonly kind: 'none'; readonly code: 'E0201' | 'E0202' | 'E0301'; readonly message: string };

/** The generated plan of `from → to` (`E0201` when the matrix has no entry). */
export function planOf(
  from: PortType,
  to: PortType,
): ConversionPlan | { readonly ok: false; readonly code: 'E0201'; readonly message: string } {
  return PLAN[from][to] ?? { ok: false, code: 'E0201', message: `incompatible types: ${from} cannot feed ${to}` };
}

/**
 * Classifies a drop. `from`/`to` are resolved types when the engine reported
 * them (`graph.types`), else the best match among the spec's admitted types
 * (a polymorphic port accepts whatever class gives the best drop). Explicit
 * converters (02 §3.5 `E:` cells: reductions, probes) come from the catalogue
 * entries the editor knows how to insert.
 */
export function classifyDrop(from: PortTypeSpec | PortType, to: PortTypeSpec | PortType): DropClass {
  const froms = typeof from === 'string' ? [from] : admittedTypes(from);
  const tos = typeof to === 'string' ? [to] : admittedTypes(to);
  let best: DropClass | null = null;
  for (const f of froms) {
    for (const t of tos) {
      const c = classifyConcrete(f, t);
      if (best === null || DROP_RANK[c.kind] < DROP_RANK[best.kind]) best = c;
      if (best.kind === 'exact') return best;
    }
  }
  return best ?? { kind: 'none', code: 'E0202', message: 'the port admits no type' };
}

/** The converter glyph text of a chain (`▦`, `◐▦`), for the wire label and the drop preview. */
export function chainGlyph(chain: readonly AutoConverterName[]): string {
  return chain.map((c) => AUTO_CONVERTERS[c].glyph).join('');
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
export function indexResolvedTypes(result: {
  readonly epoch: number;
  readonly ports: readonly Json[] | readonly unknown[];
}): ResolvedTypes {
  const map = new Map<string, ResolvedPort>();
  for (const raw of result.ports as readonly unknown[]) {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) continue;
    const r = raw as Readonly<Record<string, unknown>>;
    const node = r['node'];
    const port = r['port'];
    const dir = r['dir'];
    if (typeof node !== 'string' || typeof port !== 'string' || (dir !== 'in' && dir !== 'out')) continue;
    const rate = r['rate'];
    map.set(resolvedKey(node, dir, port), {
      type: parsePortType(r['resolved']),
      rate: rate === 'compile' || rate === 'render' ? rate : 'control',
      latency: typeof r['latency'] === 'number' && Number.isFinite(r['latency']) ? r['latency'] : 0,
    });
  }
  return { epoch: result.epoch, get: (node, dir, port) => map.get(resolvedKey(node, dir, port)) };
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

/** Every M1 port type in `compat.ts` order. */
export const ALL_PORT_TYPES: readonly PortType[] = Object.keys(PLAN) as PortType[];

const ELEMS: readonly Elem[] = ['Scalar', 'Vec2', 'Vec3', 'Color'];

const SIMPLE_TYPES: readonly PortType[] = ALL_PORT_TYPES.filter((t) => !t.includes('<'));

const TYPE_CLASSES: readonly TypeClass[] = ['Numeric', 'Elem', 'Spatial', 'Pointwise', 'ControlAny', 'Any'];

function isElem(v: unknown): v is Elem {
  return typeof v === 'string' && (ELEMS as readonly string[]).includes(v);
}

function isTypeClass(v: unknown): v is TypeClass {
  return typeof v === 'string' && (TYPE_CLASSES as readonly string[]).includes(v);
}

const CONTROL_TYPES: readonly PortType[] = [
  'Scalar',
  'Int',
  'Bool',
  'Vec2',
  'Vec3',
  'Vec4',
  'Color',
  'Trigger',
  'AudioFeatures',
];

/** Class membership (`lux_graph::types::class_contains`, 02 §3.4). */
export function classContains(c: TypeClass, t: PortType): boolean {
  switch (c) {
    case 'Numeric':
      return t === 'Scalar' || t === 'Int' || t === 'Vec2' || t === 'Vec3' || t === 'Vec4' || t === 'Color';
    case 'Elem':
      return t === 'Scalar' || t === 'Vec2' || t === 'Vec3' || t === 'Color';
    case 'Spatial':
      return t === 'Frame' || t === 'Texture' || t === 'Field<Color>' || t === 'PixelSignal<Color>';
    case 'Pointwise':
      return t === 'Frame' || t.startsWith('Field<') || t.startsWith('PixelSignal<');
    case 'ControlAny':
      return CONTROL_TYPES.includes(t);
    case 'Any':
      return true;
  }
}

/** The concrete type a spec stands for before inference (`class_default`, 02 §6.3 step 4). */
export function specDefault(spec: PortTypeSpec): PortType {
  switch (spec.kind) {
    case 'exact':
      return spec.type;
    case 'var':
    case 'lifted': {
      const c = spec.kind === 'var' ? spec.class : spec.elemClass;
      return c === 'Numeric' || c === 'Elem' || c === 'ControlAny' ? 'Scalar' : 'Field<Color>';
    }
  }
}

/** The port type of a wired param (`ParamKind::port_type`): null when the param cannot be wired. */
export function paramPortType(spec: { readonly kind: string; readonly n?: number }): PortType | null {
  switch (spec.kind) {
    case 'float':
    case 'int':
    case 'bool':
    case 'enum':
      return 'Scalar';
    case 'color':
      return 'Color';
    case 'vec':
      return spec.n === 2 ? 'Vec2' : spec.n === 3 ? 'Vec3' : 'Vec4';
    default:
      return null;
  }
}

const SPOKEN_ELEM: Readonly<Record<Elem, string>> = {
  Scalar: 'scalar',
  Vec2: '2-vector',
  Vec3: '3-vector',
  Color: 'colour',
};

const SUFFIX: Readonly<Record<Elem, string>> = { Scalar: '·S', Vec2: '·2', Vec3: '·3', Color: '·C' };

function look(color: PortColorKey, shape: PortShape, wire: WireStyle, spoken: string, suffix = ''): PortLook {
  return { color, shape, wire, suffix, spoken };
}

const UNRESOLVED_LOOK: PortLook = look('Geometry', 'circle-small', 'thin-dashed', 'unresolved type');

function buildLooks(): Readonly<Record<PortType, PortLook>> {
  const out: Partial<Record<PortType, PortLook>> = {
    Frame: look('Frame', 'rounded-square', 'thick', 'frame'),
    Texture: look('Texture', 'square', 'thick', 'texture'),
    Scalar: look('Scalar', 'circle-small', 'thin', 'scalar'),
    Int: look('Int', 'square-small', 'thin', 'integer'),
    Bool: look('Bool', 'diamond-small', 'thin', 'boolean'),
    Vec2: look('Vec', 'circle-ticks', 'thin', '2-vector'),
    Vec3: look('Vec', 'circle-ticks', 'thin', '3-vector'),
    Vec4: look('Vec', 'circle-ticks', 'thin', '4-vector'),
    Color: look('Color', 'circle-ring', 'thin', 'colour'),
    Trigger: look('Trigger', 'diamond', 'thin-dashed', 'trigger'),
    AudioFeatures: look('AudioFeatures', 'wave', 'thin', 'audio features'),
    Selection: look('Selection', 'hexagon', 'thin-dotted', 'selection'),
    Geometry: look('Geometry', 'triangle', 'thin-dotted', 'geometry'),
  };
  for (const e of ELEMS) {
    out[`Field<${e}>`] = look('Field', 'circle-dot', 'medium', `field of ${SPOKEN_ELEM[e]}`, SUFFIX[e]);
    out[`PixelSignal<${e}>`] = look(
      'PixelSignal',
      'circle-bar',
      'medium',
      `pixel signal of ${SPOKEN_ELEM[e]}`,
      SUFFIX[e],
    );
  }
  const missing = ALL_PORT_TYPES.filter((t) => out[t] === undefined);
  if (missing.length > 0) throw new Error(`port looks missing for ${missing.join(', ')}`);
  return out as Readonly<Record<PortType, PortLook>>;
}

const LOOKS = buildLooks();

/** Drop class preference: lower is better. */
export const DROP_RANK: Readonly<Record<DropClass['kind'], number>> = {
  exact: 0,
  promote: 1,
  auto: 2,
  explicit: 3,
  none: 4,
};

/**
 * Explicit converters (02 §3.5 `E:` cells) that M1 registers: offered on drop
 * in a popover, never inserted silently. The reductions (Average, Probe) of
 * the spec table are not in the M1 catalogue, so those drops stay `none`.
 */
export const EXPLICIT_CONVERTERS: readonly {
  readonly from: PortType;
  readonly to: PortType;
  readonly nodeType: string;
  readonly label: string;
  readonly inPort: string;
  readonly outPort: string;
}[] = [
  {
    from: 'Vec3',
    to: 'Scalar',
    nodeType: 'lux.ctl.vec_split@1',
    label: 'Split vector (x)',
    inPort: 'in',
    outPort: 'x',
  },
  {
    from: 'Color',
    to: 'Scalar',
    nodeType: 'lux.ctl.color_split@1',
    label: 'Split colour (first channel)',
    inPort: 'in',
    outPort: 'c1',
  },
];

function classifyConcrete(from: PortType, to: PortType): DropClass {
  const plan = planOf(from, to);
  if (plan.ok) {
    if (plan.chain.length > 0) return { kind: 'auto', chain: plan.chain, promote: plan.promote };
    return plan.promote ? { kind: 'promote' } : { kind: 'exact' };
  }
  if (plan.code !== 'E0202') {
    const x = EXPLICIT_CONVERTERS.find((c) => c.from === from && c.to === to);
    if (x !== undefined)
      return { kind: 'explicit', nodeType: x.nodeType, label: x.label, inPort: x.inPort, outPort: x.outPort };
  }
  return { kind: 'none', code: plan.code, message: plan.message };
}

function resolvedKey(node: EntityId, dir: 'in' | 'out', port: string): string {
  return `${node}|${dir}|${port}`;
}

/** Lossy auto conversions (W0203): the glyph is amber. */
export function isLossyChain(chain: readonly AutoConverterName[]): boolean {
  return chain.some((c) => c === 'Gray' || c === 'FieldToTex' || c === 'EdgeDetect');
}

/** True for types drawn as an image thumbnail (07 §8.6 table). */
export function isImageType(t: PortType): boolean {
  return t === 'Frame' || t.startsWith('Field<') || t.startsWith('PixelSignal<');
}

/** True for types with a scalar/colour preview (sparkline / swatch). */
export function isScalarPreviewType(t: PortType): boolean {
  return t === 'Scalar' || t === 'Int' || t === 'Bool' || t === 'Color';
}
