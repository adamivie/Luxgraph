/**
 * Selection language helpers (03 §7): the typed `SelectionExpr` JSON
 * (externally tagged, as serde writes `lux_model::SelectionExpr`), builders
 * for the selection builder UI, and `renderSelection`, a faithful mirror of
 * `lux_stage::render_selection` so the Studio shows canonical text before the
 * engine round-trips `stage.selection.resolve` (and when it is unavailable).
 *
 * Owner: stage agent.
 */

import { type EntityId, type Json } from '../json';
import { type EmitterId, type StageDoc } from './doc';

export type SelectionExpr =
  | 'All'
  | 'None'
  | { readonly Emitter: EmitterId }
  | { readonly NameGlob: string }
  | { readonly Tag: string }
  | { readonly Not: SelectionExpr }
  | { readonly And: readonly SelectionExpr[] }
  | { readonly Or: readonly SelectionExpr[] }
  | { readonly Group: EntityId }
  | { readonly SubProp: readonly [EntityId, EntityId] }
  | { readonly Assembly: EntityId }
  | { readonly ModelType: string }
  | { readonly Canvas: EntityId }
  | { readonly Saved: EntityId }
  | { readonly ControllerPort: readonly [EntityId, number] }
  | {
      readonly Region: {
        readonly min: readonly [number, number, number];
        readonly max: readonly [number, number, number];
      };
    }
  | { readonly Strand: readonly [EmitterId, number] }
  | { readonly Slice: { readonly emitter: EmitterId; readonly start: number; readonly end: number } }
  | { readonly Diff: readonly [SelectionExpr, SelectionExpr] };

/** `Or` of the given props (the plain click/marquee selection as an expression). */
export function propsExpr(ids: readonly EntityId[]): SelectionExpr {
  if (ids.length === 0) return 'None';
  const atoms = ids.map((id): SelectionExpr => ({ Emitter: { Prop: id } }));
  return atoms.length === 1 && atoms[0] !== undefined ? atoms[0] : { Or: atoms };
}

function isRec(v: unknown): v is Readonly<Record<string, unknown>> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function emitter(v: unknown): EmitterId | null {
  if (!isRec(v)) return null;
  if (typeof v['Prop'] === 'string') return { Prop: v['Prop'] };
  if (typeof v['Fixture'] === 'string') return { Fixture: v['Fixture'] };
  return null;
}

function nat(v: unknown): v is number {
  return typeof v === 'number' && Number.isInteger(v) && v >= 0;
}

function vec3(v: unknown): readonly [number, number, number] | null {
  if (!Array.isArray(v) || v.length !== 3) return null;
  const [x, y, z] = v as unknown[];
  return typeof x === 'number' && typeof y === 'number' && typeof z === 'number' ? [x, y, z] : null;
}

/** Validates untrusted JSON as a `SelectionExpr`; `null` if any node is malformed. */
export function parseSelectionExpr(v: unknown): SelectionExpr | null {
  if (v === 'All' || v === 'None') return v;
  if (!isRec(v)) return null;
  const keys = Object.keys(v);
  if (keys.length !== 1) return null;
  const k = keys[0] ?? '';
  const b = v[k];
  const s = (x: unknown): x is string => typeof x === 'string';
  switch (k) {
    case 'Emitter': {
      const e = emitter(b);
      return e === null ? null : { Emitter: e };
    }
    case 'NameGlob':
    case 'Tag':
    case 'ModelType':
    case 'Group':
    case 'Assembly':
    case 'Canvas':
    case 'Saved':
      return s(b) ? ({ [k]: b } as SelectionExpr) : null;
    case 'Not': {
      const x = parseSelectionExpr(b);
      return x === null ? null : { Not: x };
    }
    case 'And':
    case 'Or': {
      if (!Array.isArray(b)) return null;
      const items = b.map((x: unknown) => parseSelectionExpr(x));
      if (items.some((x) => x === null)) return null;
      return k === 'And' ? { And: items as SelectionExpr[] } : { Or: items as SelectionExpr[] };
    }
    case 'SubProp':
      return Array.isArray(b) && b.length === 2 && s(b[0]) && s(b[1]) ? { SubProp: [b[0], b[1]] } : null;
    case 'ControllerPort':
      return Array.isArray(b) && b.length === 2 && s(b[0]) && nat(b[1]) ? { ControllerPort: [b[0], b[1]] } : null;
    case 'Region': {
      if (!isRec(b)) return null;
      const min = vec3(b['min']);
      const max = vec3(b['max']);
      return min === null || max === null ? null : { Region: { min, max } };
    }
    case 'Strand': {
      if (!Array.isArray(b) || b.length !== 2) return null;
      const e = emitter(b[0]);
      return e !== null && nat(b[1]) ? { Strand: [e, b[1]] } : null;
    }
    case 'Slice': {
      if (!isRec(b)) return null;
      const e = emitter(b['emitter']);
      return e !== null && nat(b['start']) && nat(b['end'])
        ? { Slice: { emitter: e, start: b['start'], end: b['end'] } }
        : null;
    }
    case 'Diff': {
      if (!Array.isArray(b) || b.length !== 2) return null;
      const l = parseSelectionExpr(b[0]);
      const r = parseSelectionExpr(b[1]);
      return l === null || r === null ? null : { Diff: [l, r] };
    }
    default:
      return null;
  }
}

/** Expression → JSON for the Document / `stage.selection.resolve {expr}`. */
export function selectionJson(expr: SelectionExpr): Json {
  return expr;
}

// ------------------------------------------------------------------ rendering

function quote(text: string): string {
  return `"${text.replace(/"/g, '\\"')}"`;
}

function escapeGlob(s: string): string {
  return s.replace(/[\\*?]/g, (c) => `\\${c}`);
}

function named(kind: string, name: string | undefined, missing: string): string {
  return `${kind}:${quote(name === undefined ? `<missing ${missing}>` : escapeGlob(name))}`;
}

/**
 * Formats an `f32` the way Rust's `Display` does: the shortest decimal that
 * round-trips through `f32`, never in exponent notation.
 */
export function formatF32(v: number): string {
  const f = Math.fround(v);
  if (!Number.isFinite(f)) return f > 0 ? 'inf' : f < 0 ? '-inf' : 'NaN';
  if (Object.is(f, -0)) return '-0';
  let best = String(f);
  for (let p = 1; p <= 9; p += 1) {
    const s = f.toPrecision(p);
    if (Math.fround(Number(s)) === f) {
      best = s;
      break;
    }
  }
  const n = Number(best);
  // Expand exponent notation and drop trailing zeros.
  let out = Math.abs(n) >= 1e21 || Math.abs(n) < 1e-6 ? expand(best) : String(n);
  if (out.includes('.')) out = out.replace(/\.?0+$/, '');
  return out;
}

function expand(s: string): string {
  const m = /^(-?)(\d)(?:\.(\d+))?e([+-]\d+)$/.exec(Number(s).toExponential());
  if (m === null) return s;
  const [, sign = '', lead = '', frac = '', expText = '0'] = m;
  const exp = Number(expText);
  const digits = lead + frac;
  if (exp >= 0) return sign + digits.padEnd(exp + 1, '0');
  return `${sign}0.${'0'.repeat(-exp - 1)}${digits}`;
}

function propName(doc: StageDoc, id: EntityId): string | undefined {
  return doc.props[id]?.name;
}

function render(e: SelectionExpr, doc: StageDoc, level: number): string {
  if (e === 'All') return 'all';
  if (e === 'None') return 'none';
  if ('Emitter' in e) {
    const em = e.Emitter;
    return 'Prop' in em ? named('prop', propName(doc, em.Prop), em.Prop) : `fixture:${quote(em.Fixture)}`;
  }
  if ('NameGlob' in e) return `prop:${quote(e.NameGlob)}`;
  if ('Tag' in e) return `tag:${e.Tag}`;
  if ('Group' in e) return named('group', doc.groups[e.Group]?.name, e.Group);
  if ('Assembly' in e) return named('assembly', doc.assemblies[e.Assembly]?.name, e.Assembly);
  if ('Canvas' in e) return named('canvas', doc.canvases[e.Canvas]?.name, e.Canvas);
  if ('Saved' in e) return named('saved', doc.selections[e.Saved]?.name, e.Saved);
  if ('SubProp' in e) {
    const [p, s] = e.SubProp;
    const pn = propName(doc, p);
    const sp = doc.subprops[s];
    return named('sub', pn !== undefined && sp !== undefined ? `${pn}/${sp.name}` : undefined, s);
  }
  if ('ModelType' in e) return `model:${e.ModelType}`;
  if ('ControllerPort' in e) {
    const [c, port] = e.ControllerPort;
    return `${named('port', doc.controllers[c]?.name, c)}/${String(port)}`;
  }
  if ('Strand' in e) {
    const [em, k] = e.Strand;
    const head =
      'Prop' in em ? named('strand', propName(doc, em.Prop), em.Prop) : named('strand', undefined, em.Fixture);
    return `${head}/${String(k)}`;
  }
  if ('Slice' in e) {
    const { emitter: em, start, end } = e.Slice;
    const head = 'Prop' in em ? named('prop', propName(doc, em.Prop), em.Prop) : named('prop', undefined, em.Fixture);
    return `${head}[${String(start)}..${String(end)}]`;
  }
  if ('Region' in e) {
    const { min, max } = e.Region;
    return `region(${[...min, ...max].map(formatF32).join(', ')})`;
  }
  if ('Not' in e) return `!${render(e.Not, doc, 3)}`;
  if ('Diff' in e) {
    const body = `${render(e.Diff[0], doc, 1)} - ${render(e.Diff[1], doc, 2)}`;
    return level >= 2 ? `(${body})` : body;
  }
  const or = 'Or' in e;
  const items = 'Or' in e ? e.Or : e.And;
  const [sep, child, wrapAt] = or ? [' | ', 1, 1] : [' & ', 3, 3];
  const inner = items.length === 0 ? (or ? 'none' : 'all') : items.map((x) => render(x, doc, child)).join(sep);
  return level >= wrapAt || items.length === 0 ? `(${inner})` : inner;
}

/** Canonical text of an expression (03 `render_selection`): names resolved against `doc`. */
export function renderSelection(expr: SelectionExpr, doc: StageDoc): string {
  return render(expr, doc, 0);
}

/** True when the expression contains dynamic atoms (globs, tags, model types, regions; 03 Q12). */
export function isDynamicSelection(expr: SelectionExpr): boolean {
  if (expr === 'All' || expr === 'None') return false;
  if ('NameGlob' in expr || 'Tag' in expr || 'ModelType' in expr || 'Region' in expr) return true;
  if ('Not' in expr) return isDynamicSelection(expr.Not);
  if ('And' in expr) return expr.And.some(isDynamicSelection);
  if ('Or' in expr) return expr.Or.some(isDynamicSelection);
  if ('Diff' in expr) return isDynamicSelection(expr.Diff[0]) || isDynamicSelection(expr.Diff[1]);
  return false;
}

/** The props an expression names explicitly (`prop:`, slices, strands), for highlighting before resolve. */
export function explicitProps(expr: SelectionExpr): readonly EntityId[] {
  const out = new Set<EntityId>();
  const walk = (e: SelectionExpr): void => {
    if (e === 'All' || e === 'None') return;
    if ('Emitter' in e && 'Prop' in e.Emitter) out.add(e.Emitter.Prop);
    else if ('Slice' in e && 'Prop' in e.Slice.emitter) out.add(e.Slice.emitter.Prop);
    else if ('Strand' in e && 'Prop' in e.Strand[0]) out.add(e.Strand[0].Prop);
    else if ('SubProp' in e) out.add(e.SubProp[0]);
    else if ('And' in e) e.And.forEach(walk);
    else if ('Or' in e) e.Or.forEach(walk);
    else if ('Diff' in e) walk(e.Diff[0]);
  };
  walk(expr);
  return [...out];
}

// ------------------------------------------------------------------ error spans (W11)

/** UTF-16 index of the `cp`-th code point of `text` (clamped to the end). */
export function codePointsToUtf16(text: string, cp: number): number {
  let i = 0;
  for (let n = 0; n < cp && i < text.length; n += 1) {
    const c = text.codePointAt(i) ?? 0;
    i += c > 0xffff ? 2 : 1;
  }
  return Math.min(i, text.length);
}

/** UTF-16 index of UTF-8 byte offset `bytes` of `text` (clamped; a byte inside a character rounds down). */
export function utf8BytesToUtf16(text: string, bytes: number): number {
  let i = 0;
  let b = 0;
  while (i < text.length) {
    const c = text.codePointAt(i) ?? 0;
    const w = c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4;
    if (b + w > bytes) break;
    b += w;
    i += c > 0xffff ? 2 : 1;
  }
  return i;
}

/** Number of code points in `text[0, utf16)`. */
export function utf16ToCodePoints(text: string, utf16: number): number {
  let n = 0;
  for (let i = 0; i < utf16 && i < text.length; n += 1) {
    const c = text.codePointAt(i) ?? 0;
    i += c > 0xffff ? 2 : 1;
  }
  return n;
}

/** Where to underline a query error, in UTF-16 indices, and its 1-based character column. */
export interface ErrorSpan {
  readonly start: number;
  readonly end: number;
  readonly column: number;
}

/**
 * An engine `SelectionErrorInfo` (B3) as a span of `text`: `char_offset` /
 * `char_len` count code points (what a user counts); engines without them
 * give UTF-8 byte offsets only.
 */
export function engineErrorSpan(
  text: string,
  e: { readonly offset: number; readonly len: number; readonly char_offset?: number; readonly char_len?: number },
): ErrorSpan {
  if (e.char_offset !== undefined) {
    const start = codePointsToUtf16(text, e.char_offset);
    const end = codePointsToUtf16(text, e.char_offset + Math.max(1, e.char_len ?? e.len));
    return { start, end, column: e.char_offset + 1 };
  }
  const start = utf8BytesToUtf16(text, e.offset);
  const end = Math.max(start, utf8BytesToUtf16(text, e.offset + Math.max(1, e.len)));
  return {
    start,
    end: end === start ? Math.min(text.length, start + 1) : end,
    column: utf16ToCodePoints(text, start) + 1,
  };
}

/** A local parse error (UTF-16 offsets) as a span with its character column. */
export function localErrorSpan(text: string, e: { readonly offset: number; readonly len: number }): ErrorSpan {
  const start = Math.min(e.offset, text.length);
  const end = Math.min(text.length, start + Math.max(1, e.len));
  return { start, end, column: utf16ToCodePoints(text, start) + 1 };
}
