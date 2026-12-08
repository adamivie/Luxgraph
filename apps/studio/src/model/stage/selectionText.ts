/**
 * Selection language text (03 §7): a parser for the canonical text that
 * `renderSelection` writes, and a local evaluator to props. The engine's
 * `stage.selection.resolve` (B3) is authoritative; these let the selection
 * builder show errors, counts and highlights while typing and when the
 * engine predates B3.
 *
 * Grammar (lowest precedence first):
 *   or    := diff ('|' diff)*
 *   diff  := and ('-' and)*
 *   and   := unary ('&' unary)*
 *   unary := '!' unary | atom
 *   atom  := '(' or ')' | 'all' | 'none' | 'region(' n,n,n,n,n,n ')'
 *          | kind ':' value suffix?
 *
 * Owner: stage agent.
 */

import { type EntityId } from '../json';
import { type EmitterId, type StageDoc } from './doc';
import { parseSelectionExpr, type SelectionExpr } from './selection';

export interface SelectionParseError {
  readonly offset: number;
  readonly len: number;
  readonly message: string;
}

export type SelectionParse =
  { readonly ok: true; readonly expr: SelectionExpr } | { readonly ok: false; readonly error: SelectionParseError };

class ParseFailure extends Error {
  readonly offset: number;
  readonly len: number;
  constructor(offset: number, len: number, message: string) {
    super(message);
    this.offset = offset;
    this.len = len;
  }
}

const KINDS = [
  'prop',
  'fixture',
  'tag',
  'group',
  'assembly',
  'canvas',
  'saved',
  'sub',
  'model',
  'port',
  'strand',
] as const;
type Kind = (typeof KINDS)[number];

function isKind(s: string): s is Kind {
  return (KINDS as readonly string[]).includes(s);
}

/** True when `s` has an unescaped glob metacharacter. */
function hasGlob(s: string): boolean {
  for (let i = 0; i < s.length; i += 1) {
    const c = s[i];
    if (c === '\\') i += 1;
    else if (c === '*' || c === '?') return true;
  }
  return false;
}

function unescapeGlob(s: string): string {
  return s.replace(/\\([\\*?])/g, '$1');
}

/** Glob match (`*`, `?`, `\` escapes), case-sensitive like the engine. */
export function globMatch(pattern: string, text: string): boolean {
  let re = '^';
  for (let i = 0; i < pattern.length; i += 1) {
    const c = pattern.charAt(i);
    if (c === '\\' && i + 1 < pattern.length) {
      i += 1;
      re += pattern.charAt(i).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    } else if (c === '*') re += '.*';
    else if (c === '?') re += '.';
    else re += c.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  }
  return new RegExp(`${re}$`, 's').test(text);
}

class Parser {
  private i = 0;
  private readonly src: string;
  private readonly doc: StageDoc;
  constructor(src: string, doc: StageDoc) {
    this.src = src;
    this.doc = doc;
  }

  parse(): SelectionExpr {
    this.ws();
    if (this.i >= this.src.length) throw new ParseFailure(0, 0, 'empty selection');
    const e = this.or();
    this.ws();
    if (this.i < this.src.length) throw new ParseFailure(this.i, 1, `unexpected '${this.src.charAt(this.i)}'`);
    return e;
  }

  private ws(): void {
    while (this.i < this.src.length && /\s/.test(this.src.charAt(this.i))) this.i += 1;
  }

  private eat(c: string): boolean {
    this.ws();
    if (this.src.startsWith(c, this.i)) {
      this.i += c.length;
      return true;
    }
    return false;
  }

  private or(): SelectionExpr {
    const items = [this.diff()];
    while (this.eat('|')) items.push(this.diff());
    return items.length === 1 && items[0] !== undefined ? items[0] : { Or: items };
  }

  private diff(): SelectionExpr {
    let left = this.and();
    while (this.eat('-')) left = { Diff: [left, this.and()] };
    return left;
  }

  private and(): SelectionExpr {
    const items = [this.unary()];
    while (this.eat('&')) items.push(this.unary());
    return items.length === 1 && items[0] !== undefined ? items[0] : { And: items };
  }

  private unary(): SelectionExpr {
    if (this.eat('!')) return { Not: this.unary() };
    return this.atom();
  }

  private atom(): SelectionExpr {
    this.ws();
    const start = this.i;
    if (this.eat('(')) {
      this.ws();
      if (this.eat(')')) return { Or: [] };
      const e = this.or();
      if (!this.eat(')')) throw new ParseFailure(this.i, 1, "expected ')'");
      return e;
    }
    const word = /^[A-Za-z_]+/.exec(this.src.slice(this.i))?.[0] ?? '';
    if (word === '') {
      if (this.i >= this.src.length) throw new ParseFailure(this.i, 0, 'expected a selection term');
      throw new ParseFailure(this.i, 1, `unexpected '${this.src.charAt(this.i)}'`);
    }
    this.i += word.length;
    const lower = word.toLowerCase();
    if (lower === 'region' && this.eat('(')) return this.region(start);
    if (this.src.charAt(this.i) !== ':') {
      if (lower === 'all') return 'All';
      if (lower === 'none') return 'None';
      throw new ParseFailure(start, word.length, `unknown term '${word}' (try prop:, tag:, group:, model:)`);
    }
    if (!isKind(lower)) throw new ParseFailure(start, word.length, `unknown selector '${word}:'`);
    this.i += 1;
    const valueAt = this.i;
    const value = this.value();
    return this.term(lower, value, valueAt);
  }

  private value(): string {
    if (this.src.charAt(this.i) === '"') {
      let out = '';
      this.i += 1;
      while (this.i < this.src.length) {
        const c = this.src.charAt(this.i);
        if (c === '\\' && this.src.charAt(this.i + 1) === '"') {
          out += '"';
          this.i += 2;
        } else if (c === '"') {
          this.i += 1;
          return out;
        } else {
          out += c;
          this.i += 1;
        }
      }
      throw new ParseFailure(this.i, 0, 'unterminated quote');
    }
    const m = /^(?:[A-Za-z0-9_.*?#]|\\.)+/.exec(this.src.slice(this.i))?.[0] ?? '';
    if (m === '') throw new ParseFailure(this.i, 1, 'expected a name');
    this.i += m.length;
    return m;
  }

  private number(): number {
    this.ws();
    const m = /^-?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?/i.exec(this.src.slice(this.i))?.[0] ?? '';
    if (m === '') throw new ParseFailure(this.i, 1, 'expected a number');
    this.i += m.length;
    return Number(m);
  }

  private nat(): number {
    const at = this.i;
    const m = /^\d+/.exec(this.src.slice(this.i))?.[0] ?? '';
    if (m === '') throw new ParseFailure(at, 1, 'expected a whole number');
    this.i += m.length;
    return Number(m);
  }

  private region(start: number): SelectionExpr {
    const n: number[] = [];
    for (let k = 0; k < 6; k += 1) {
      if (k > 0 && !this.eat(',')) throw new ParseFailure(this.i, 1, "expected ','");
      n.push(this.number());
    }
    if (!this.eat(')')) throw new ParseFailure(this.i, 1, "expected ')'");
    const [a = 0, b = 0, c = 0, d = 0, e = 0, f = 0] = n;
    if (a > d || b > e || c > f) throw new ParseFailure(start, this.i - start, 'region min exceeds max');
    return { Region: { min: [a, b, c], max: [d, e, f] } };
  }

  private byName<T extends { readonly id: EntityId; readonly name: string }>(
    table: Readonly<Record<EntityId, T>>,
    name: string,
    what: string,
    at: number,
  ): EntityId {
    const plain = unescapeGlob(name);
    const hit = Object.values(table).find((x) => x.name === plain) ?? table[plain];
    if (hit === undefined) throw new ParseFailure(at, this.i - at, `no ${what} named "${plain}"`);
    return hit.id;
  }

  private propId(name: string, at: number): EntityId {
    return this.byName(this.doc.props, name, 'prop', at);
  }

  private term(kind: Kind, value: string, at: number): SelectionExpr {
    switch (kind) {
      case 'prop': {
        if (hasGlob(value) && !this.src.startsWith('[', this.i)) return { NameGlob: value };
        const emitter: EmitterId = { Prop: this.propId(value, at) };
        if (this.src.charAt(this.i) === '[') {
          this.i += 1;
          const s = this.nat();
          if (!this.src.startsWith('..', this.i)) throw new ParseFailure(this.i, 1, "expected '..'");
          this.i += 2;
          const e = this.nat();
          if (this.src.charAt(this.i) !== ']') throw new ParseFailure(this.i, 1, "expected ']'");
          this.i += 1;
          if (e < s) throw new ParseFailure(at, this.i - at, 'slice end is before its start');
          return { Slice: { emitter, start: s, end: e } };
        }
        return { Emitter: emitter };
      }
      case 'fixture':
        return { Emitter: { Fixture: unescapeGlob(value) } };
      case 'tag':
        return { Tag: value };
      case 'model':
        return { ModelType: value };
      case 'group':
        return { Group: this.byName(this.doc.groups, value, 'group', at) };
      case 'assembly':
        return { Assembly: this.byName(this.doc.assemblies, value, 'assembly', at) };
      case 'canvas':
        return { Canvas: this.byName(this.doc.canvases, value, 'canvas', at) };
      case 'saved':
        return { Saved: this.byName(this.doc.selections, value, 'saved selection', at) };
      case 'sub': {
        const slash = value.lastIndexOf('/');
        if (slash < 0) throw new ParseFailure(at, this.i - at, 'expected "prop/subprop"');
        const prop = this.propId(value.slice(0, slash), at);
        const subName = unescapeGlob(value.slice(slash + 1));
        const sub = Object.values(this.doc.subprops).find((s) => s.prop === prop && s.name === subName);
        if (sub === undefined) throw new ParseFailure(at, this.i - at, `no subprop named "${subName}"`);
        return { SubProp: [prop, sub.id] };
      }
      case 'port':
      case 'strand': {
        if (this.src.charAt(this.i) !== '/') throw new ParseFailure(this.i, 1, "expected '/'");
        this.i += 1;
        const n = this.nat();
        if (kind === 'port') return { ControllerPort: [this.byName(this.doc.controllers, value, 'controller', at), n] };
        return { Strand: [{ Prop: this.propId(value, at) }, n] };
      }
    }
  }
}

/** Parses selection text against `doc` (names resolve to ids). */
export function parseSelectionText(text: string, doc: StageDoc): SelectionParse {
  try {
    return { ok: true, expr: new Parser(text, doc).parse() };
  } catch (err) {
    if (err instanceof ParseFailure)
      return { ok: false, error: { offset: err.offset, len: err.len, message: err.message } };
    throw err;
  }
}

/** Props an expression selects (whole-prop granularity; slices and strands count their prop). */
export function evaluateSelection(expr: SelectionExpr, doc: StageDoc): ReadonlySet<EntityId> {
  const all = Object.keys(doc.props);
  const seen = new Set<EntityId>();
  const groupProps = (id: EntityId, out: Set<EntityId>): void => {
    if (seen.has(id)) return;
    seen.add(id);
    for (const m of doc.groups[id]?.members ?? []) {
      if (m.kind === 'emitter') {
        if ('Prop' in m.id) out.add(m.id.Prop);
      } else if (m.kind === 'sub_prop') out.add(m.prop);
      else groupProps(m.id, out);
    }
    seen.delete(id);
  };
  const inAssembly = (parent: EntityId | null, asm: EntityId): boolean => {
    let p = parent;
    for (let guard = 0; p !== null && guard < 256; guard += 1) {
      if (p === asm) return true;
      p = doc.assemblies[p]?.parent ?? null;
    }
    return false;
  };
  const ev = (e: SelectionExpr): Set<EntityId> => {
    if (e === 'All') return new Set(all);
    if (e === 'None') return new Set();
    if ('Emitter' in e) return new Set('Prop' in e.Emitter && e.Emitter.Prop in doc.props ? [e.Emitter.Prop] : []);
    if ('NameGlob' in e) return new Set(all.filter((id) => globMatch(e.NameGlob, doc.props[id]?.name ?? '')));
    if ('Tag' in e) return new Set(all.filter((id) => doc.props[id]?.tags.includes(e.Tag) === true));
    if ('ModelType' in e) return new Set(all.filter((id) => doc.props[id]?.model.type === e.ModelType));
    if ('Group' in e) {
      const out = new Set<EntityId>();
      groupProps(e.Group, out);
      return out;
    }
    if ('Assembly' in e) return new Set(all.filter((id) => inAssembly(doc.props[id]?.parent ?? null, e.Assembly)));
    if ('SubProp' in e) return new Set([e.SubProp[0]]);
    if ('Slice' in e) return new Set('Prop' in e.Slice.emitter ? [e.Slice.emitter.Prop] : []);
    if ('Strand' in e) return new Set('Prop' in e.Strand[0] ? [e.Strand[0].Prop] : []);
    if ('Saved' in e) {
      if (seen.has(e.Saved)) return new Set();
      seen.add(e.Saved);
      const inner = parseSelectionExpr(doc.selections[e.Saved]?.expr);
      const out = inner === null ? new Set<EntityId>() : ev(inner);
      seen.delete(e.Saved);
      return out;
    }
    if ('Canvas' in e) {
      const key = `canvas:${e.Canvas}`;
      if (seen.has(key)) return new Set();
      seen.add(key);
      const inner = parseSelectionExpr(doc.canvases[e.Canvas]?.members);
      const out = inner === null ? new Set<EntityId>() : ev(inner);
      seen.delete(key);
      return out;
    }
    if ('ControllerPort' in e) {
      const [c, port] = e.ControllerPort;
      const out = new Set<EntityId>();
      for (const p of doc.controllers[c]?.ports ?? [])
        if (p.index === port)
          for (const r of p.runs) if ('String' in r && 'Prop' in r.String.emitter) out.add(r.String.emitter.Prop);
      return out;
    }
    if ('Region' in e) {
      const { min, max } = e.Region;
      return new Set(
        all.filter((id) => {
          const t = doc.props[id]?.transform.translation;
          return t?.every((v, k) => v >= (min[k] ?? 0) && v <= (max[k] ?? 0)) === true;
        }),
      );
    }
    if ('Not' in e) {
      const inner = ev(e.Not);
      return new Set(all.filter((id) => !inner.has(id)));
    }
    if ('Diff' in e) {
      const right = ev(e.Diff[1]);
      return new Set([...ev(e.Diff[0])].filter((id) => !right.has(id)));
    }
    if ('And' in e) {
      const sets = e.And.map(ev);
      return new Set(all.filter((id) => sets.every((s) => s.has(id))));
    }
    const out = new Set<EntityId>();
    for (const x of e.Or) for (const id of ev(x)) out.add(id);
    return out;
  };
  return ev(expr);
}
