/**
 * Param values of graph nodes (02 §5.2, 07 §8.7): the widget each
 * `ParamSpec` kind (and unit) maps to, value narrowing, clamping (mirrors
 * `lux_graph::params::ParamKind::decode` + `ParamMetaRt::clamp`, so a
 * prediction equals the engine's result), formatting and the structural flag.
 * Every M1 `ParamSpec` kind has a widget; the switch over kinds is exhaustive,
 * so a new engine kind fails the typecheck until its widget exists.
 *
 * No brightness or strobe caps: ranges come from the descriptor (and the
 * engine's own representational bounds: `FRAME_MAX` for colours, ±1e6 for
 * vectors, 2^24 − 1 for seeds) and nothing here narrows them further.
 *
 * Owner: panels agent (docs/dev/M1c-B2-node-editor.md §5).
 */

import { type ParamDescriptor, type ParamSpec } from '@/gen/nodes';

import { type Json } from '../json';

/** The inspector widget of a param (07 §8.7 table; unit-specialised for floats/vecs). */
export type ParamWidgetKind =
  | 'float' // Knob or slider row + ValueField with unit
  | 'angle' // float with unit Degrees: circular dial
  | 'rate' // float with unit Hz / Beats: ValueField + Hz/Beats display
  | 'int' // stepper ValueField
  | 'bool' // Toggle
  | 'enum-segmented' // ≤ 5 options
  | 'enum-select' // > 5 options
  | 'color' // ColorChip + popover picker (linear RGBW + alpha)
  | 'vec' // n ValueFields
  | 'vec-stage' // vec with unit StageMeters: fields + "pick on stage"
  | 'seed' // number + reroll
  | 'selection' // selection query field with live count (stage.selection.resolve)
  | 'text'; // text field, debounced 400 ms commit

/** Every widget kind, in inspector-golden order. */
export const PARAM_WIDGET_KINDS: readonly ParamWidgetKind[] = [
  'float',
  'angle',
  'rate',
  'int',
  'bool',
  'enum-segmented',
  'enum-select',
  'color',
  'vec',
  'vec-stage',
  'seed',
  'selection',
  'text',
];

/** Largest colour component a Frame may hold (`lux_graph::params::FRAME_MAX`): HDR, not a cap at 1. */
export const COLOR_MAX = 64;
/** Vector component bounds of the slot encoding (`ParamKind::slot_meta` for `Vec`). */
export const VEC_LIMIT = 1e6;
/** Largest seed (`lux_graph::params::SEED_MAX`: exact in an f32 slot). */
export const SEED_MAX = (1 << 24) - 1;
/** Segmented control up to this many enum options (07 §8.7), a select beyond. */
export const SEGMENTED_MAX_OPTIONS = 5;

/** The widget for a spec. */
export function widgetKind(spec: ParamSpec): ParamWidgetKind {
  switch (spec.kind) {
    case 'float':
      if (spec.unit === 'Degrees') return 'angle';
      if (spec.unit === 'Hz' || spec.unit === 'Beats') return 'rate';
      return 'float';
    case 'int':
      return 'int';
    case 'bool':
      return 'bool';
    case 'enum':
      return spec.options.length <= SEGMENTED_MAX_OPTIONS ? 'enum-segmented' : 'enum-select';
    case 'color':
      return 'color';
    case 'vec':
      return spec.unit === 'StageMeters' ? 'vec-stage' : 'vec';
    case 'seed':
      return 'seed';
    case 'selection':
      return 'selection';
    case 'text':
      return 'text';
  }
}

/** True when changing the param recompiles (not modulatable: ⟳ badge, 07 §8.7). */
export function isStructural(p: ParamDescriptor): boolean {
  return !p.modulatable;
}

/** The descriptor default as stored JSON. */
export function defaultValue(spec: ParamSpec): Json {
  switch (spec.kind) {
    case 'float':
    case 'int':
      return spec.default;
    case 'bool':
      return spec.default;
    case 'enum':
      return spec.options[spec.default]?.key ?? spec.default;
    case 'color':
      return rgbw(spec.default);
    case 'vec':
      return spec.default.slice(0, spec.n);
    case 'seed':
      return 0;
    case 'selection':
      return 'all';
    case 'text':
      return spec.default;
  }
}

function rgbw(v: readonly number[]): Json {
  return [v[0] ?? 0, v[1] ?? 0, v[2] ?? 0, v[3] ?? 0];
}

/** The effective value of a param: the node's stored value (normalized), else the descriptor default. */
export function effectiveValue(p: ParamDescriptor, stored: Json | undefined): Json {
  if (stored === undefined || stored === null) return defaultValue(p.spec);
  return normalizeValue(p.spec, stored) ?? defaultValue(p.spec);
}

function finite(v: unknown): number | null {
  return typeof v === 'number' && Number.isFinite(v) ? v : null;
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, v));
}

/** Rounds half away from zero, like Rust's `f32::round`. */
function roundRust(v: number): number {
  return Math.sign(v) * Math.round(Math.abs(v));
}

/**
 * Narrows and clamps an edited value to the spec (null when it cannot be
 * represented). Accepts the shapes the engine decodes: numbers for float / int
 * / seed; booleans or numbers for bool (> 0.5 is on); option key, label (any
 * case) or index for enums (returned as the canonical key); `[r, g, b(, w)]`
 * or `{r, g, b, w?}` for colours (returned as `[r, g, b, w]`); an n-array or a
 * splatted number for vectors; strings for selections and text.
 */
export function normalizeValue(spec: ParamSpec, value: unknown): Json | null {
  switch (spec.kind) {
    case 'float': {
      const n = finite(value);
      return n === null ? null : clamp(n, spec.min, spec.max);
    }
    case 'int': {
      const n = finite(value);
      return n === null ? null : roundRust(clamp(n, spec.min, spec.max));
    }
    case 'seed': {
      const n = finite(value);
      return n === null ? null : roundRust(clamp(n, 0, SEED_MAX));
    }
    case 'bool': {
      if (typeof value === 'boolean') return value;
      const n = finite(value);
      return n === null ? null : n > 0.5;
    }
    case 'enum': {
      if (typeof value === 'string') {
        const s = value.toLowerCase();
        const o = spec.options.find((x) => x.key.toLowerCase() === s || x.label.toLowerCase() === s);
        return o === undefined ? null : o.key;
      }
      const n = finite(value);
      if (n === null || !Number.isInteger(n) || n < 0) return null;
      return spec.options[n]?.key ?? null;
    }
    case 'color': {
      let parts: (number | null)[];
      if (Array.isArray(value) && value.length >= 3 && value.length <= 4) {
        parts = [0, 1, 2, 3].map((i) => (i < value.length ? finite(value[i]) : 0));
      } else if (typeof value === 'object' && value !== null && !Array.isArray(value)) {
        const o = value as Readonly<Record<string, unknown>>;
        parts = ['r', 'g', 'b', 'w'].map((k) => (o[k] === undefined ? 0 : finite(o[k])));
      } else return null;
      if (parts.some((x) => x === null)) return null;
      return parts.map((x) => clamp(x ?? 0, 0, COLOR_MAX));
    }
    case 'vec': {
      if (Array.isArray(value)) {
        if (value.length !== spec.n) return null;
        const parts = value.map(finite);
        if (parts.some((x) => x === null)) return null;
        return parts.map((x) => clamp(x ?? 0, -VEC_LIMIT, VEC_LIMIT));
      }
      const n = finite(value);
      return n === null ? null : Array.from({ length: spec.n }, () => clamp(n, -VEC_LIMIT, VEC_LIMIT));
    }
    case 'selection':
    case 'text':
      return typeof value === 'string' ? value : null;
  }
}

const UNIT_SUFFIX: Readonly<Record<string, string>> = {
  None: '',
  Percent: ' %',
  Seconds: ' s',
  Beats: ' beats',
  Hz: ' Hz',
  Degrees: '°',
  StageMeters: ' m',
};

/** Display unit of a float/vec unit name (`ValueField` `unit`), '' for none. */
export function unitLabel(unit: string): string {
  return (UNIT_SUFFIX[unit] ?? '').trim();
}

/** Number text with up to `max` decimals, trailing zeros trimmed ("0.42", "3", "-1.5"). */
export function formatNumber(v: number, max = 3): string {
  if (!Number.isFinite(v)) return '—';
  const fixed = v.toFixed(max);
  const trimmed = fixed.includes('.') ? fixed.replace(/0+$/, '').replace(/\.$/, '') : fixed;
  return trimmed === '-0' ? '0' : trimmed;
}

/** Decimals that suit a float range (span 1 → 3 decimals, span 100 → 1, span ≥ 1000 → 0). */
export function decimalsFor(min: number, max: number): number {
  const span = Math.abs(max - min);
  if (!Number.isFinite(span) || span === 0) return 3;
  return clamp(Math.ceil(3 - Math.log10(span)), 0, 4);
}

function hex2(v: number): string {
  return Math.round(clamp(v, 0, 1) * 255)
    .toString(16)
    .padStart(2, '0')
    .toUpperCase();
}

/** Linear → sRGB transfer (display swatches). */
export function linearToSrgb(v: number): number {
  const x = Math.max(0, v);
  return x <= 0.0031308 ? 12.92 * x : 1.055 * Math.pow(x, 1 / 2.4) - 0.055;
}

/** sRGB → linear transfer. */
export function srgbToLinear(v: number): number {
  const x = Math.max(0, v);
  return x <= 0.04045 ? x / 12.92 : Math.pow((x + 0.055) / 1.055, 2.4);
}

/** `#RRGGBB` display swatch of a linear RGBW colour (W added to RGB; HDR values above 1 saturate the swatch only). */
export function colorSwatch(value: Json): string {
  const c: readonly Json[] = Array.isArray(value) ? (value as readonly Json[]) : [];
  const comp = (i: number): number => {
    const v = c[i];
    const w = c[3];
    return (typeof v === 'number' ? v : 0) + (typeof w === 'number' ? w : 0);
  };
  return `#${hex2(linearToSrgb(comp(0)))}${hex2(linearToSrgb(comp(1)))}${hex2(linearToSrgb(comp(2)))}`;
}

/** Short text of a value with its unit ("0.42 Hz", "Sine", "#FF3B5C · W 0 · α 1"). */
export function formatValue(spec: ParamSpec, value: Json): string {
  switch (spec.kind) {
    case 'float': {
      const n = typeof value === 'number' ? value : spec.default;
      return `${formatNumber(n, decimalsFor(spec.min, spec.max))}${UNIT_SUFFIX[spec.unit] ?? ''}`;
    }
    case 'int':
    case 'seed':
      return typeof value === 'number' ? String(Math.round(value)) : '—';
    case 'bool':
      return value === true ? 'On' : 'Off';
    case 'enum': {
      const key = normalizeValue(spec, value);
      return spec.options.find((o) => o.key === key)?.label ?? '—';
    }
    case 'color': {
      const n = normalizeValue(spec, value);
      if (!Array.isArray(n)) return '—';
      const c = n as readonly Json[];
      const w = c[3];
      const wText = typeof w === 'number' && w !== 0 ? ` · W ${formatNumber(w, 2)}` : '';
      return `${colorSwatch(c)}${wText} · α ${formatNumber(spec.alpha, 2)}`;
    }
    case 'vec': {
      const v = normalizeValue(spec, value);
      if (!Array.isArray(v)) return '—';
      const suffix = UNIT_SUFFIX[spec.unit] ?? '';
      return `${v.map((x) => formatNumber(typeof x === 'number' ? x : 0, 3)).join(', ')}${suffix}`;
    }
    case 'selection':
    case 'text':
      return typeof value === 'string' ? (value === '' ? '(empty)' : value) : '—';
  }
}

function jsonRecord(v: Json): Readonly<Record<string, Json>> | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Readonly<Record<string, Json>>) : null;
}

function jsonEqual(a: Json, b: Json): boolean {
  if (a === b) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    const bb = b as readonly Json[];
    return (
      (a as readonly Json[]).length === bb.length && (a as readonly Json[]).every((x, i) => jsonEqual(x, bb[i] ?? null))
    );
  }
  const ra = jsonRecord(a);
  const rb = jsonRecord(b);
  if (ra === null || rb === null) return false;
  const ka = Object.keys(ra);
  return ka.length === Object.keys(rb).length && ka.every((k) => k in rb && jsonEqual(ra[k] ?? null, rb[k] ?? null));
}

/** True when `value` equals the default (stored values equal to the default are removed: `set_param` with `null`). */
export function isDefault(spec: ParamSpec, value: Json): boolean {
  const n = normalizeValue(spec, value);
  if (n === null) return false;
  const d = defaultValue(spec);
  if (spec.kind === 'float' && typeof n === 'number' && typeof d === 'number') return Math.abs(n - d) <= 1e-6;
  if ((spec.kind === 'color' || spec.kind === 'vec') && Array.isArray(n) && Array.isArray(d))
    return n.length === d.length && n.every((x, i) => typeof x === 'number' && Math.abs(x - Number(d[i])) <= 1e-6);
  return jsonEqual(n, d);
}

/**
 * The value to send for an edit: `null` when it equals the default (the
 * engine then drops the stored value), else the normalized value; undefined
 * when the value cannot be represented.
 */
export function storedForEdit(spec: ParamSpec, value: unknown): Json | undefined {
  const n = normalizeValue(spec, value);
  if (n === null) return undefined;
  return isDefault(spec, n) ? null : n;
}

/** A fresh random seed in the engine's exact range. */
export function rerollSeed(random: () => number = Math.random): number {
  return Math.floor(random() * (SEED_MAX + 1));
}
