/**
 * Client-side view of `//! lux.*` directives (02 §10.3, M1c-B1 §1.1) for the
 * editor: highlighting, completions and the outline. Authoritative
 * reflection is the engine's (`shader.reflect`); this parser never reports
 * errors of its own, it only tokenizes what it recognizes.
 */

import { type SourceRange } from './spans';

/** Directive kinds of the M1 grammar. */
export type DirectiveKind = 'node' | 'param' | 'input' | 'output';

export const DIRECTIVE_KINDS: readonly DirectiveKind[] = ['node', 'param', 'input', 'output'];

/** `lux.param` types. */
export const PARAM_TYPES = ['f32', 'i32', 'u32', 'bool', 'color', 'vec2', 'vec3', 'vec4', 'enum'] as const;
export type DirectiveParamType = (typeof PARAM_TYPES)[number];

/** `lux.param` attributes. */
export const PARAM_ATTRS = ['range', 'curve', 'label', 'unit', 'doc'] as const;

/** `lux.node` attributes. */
export const NODE_ATTRS = ['name', 'category', 'doc', 'loop_limit', 'loop_budget'] as const;

/** `curve(…)` and `unit(…)` arguments. */
export const PARAM_CURVES = ['linear', 'log', 'exp'] as const;
export const PARAM_UNITS = ['m', 's', 'deg', 'hz', 'beats', '%'] as const;

/** One recognized token of a directive line. */
export interface DirectiveToken {
  readonly range: SourceRange;
  readonly role: 'marker' | 'kind' | 'name' | 'type' | 'attr' | 'string' | 'number' | 'punct' | 'unknown';
}

/** One `//!` line. `kind` is null for an unknown kind (the engine reports W0703) or a legacy `@` directive. */
export interface DirectiveLine {
  readonly line: number;
  readonly kind: DirectiveKind | null;
  /** The declared name (`lux.param NAME`, `lux.input NAME`, `lux.output NAME`). */
  readonly name: string | null;
  readonly tokens: readonly DirectiveToken[];
}

interface Lexeme {
  readonly kind: 'ident' | 'number' | 'string' | 'color' | 'punct' | 'other';
  readonly from: number;
  readonly to: number;
  readonly text: string;
}

const IDENT_START = /[A-Za-z_%]/;
const IDENT_PART = /[A-Za-z0-9_.%]/;

function lex(text: string, start: number): Lexeme[] {
  const out: Lexeme[] = [];
  let i = start;
  while (i < text.length) {
    const c = text.charAt(i);
    if (c === ' ' || c === '\t' || c === '\r') {
      i += 1;
      continue;
    }
    const from = i;
    if (c === '"') {
      i += 1;
      while (i < text.length && text.charAt(i) !== '"') i += text.charAt(i) === '\\' ? 2 : 1;
      i = Math.min(i + 1, text.length);
      out.push({ kind: 'string', from, to: i, text: text.slice(from, i) });
    } else if (c === '#') {
      i += 1;
      while (i < text.length && /[0-9A-Fa-f]/.test(text.charAt(i))) i += 1;
      out.push({ kind: 'color', from, to: i, text: text.slice(from, i) });
    } else if (/[0-9]/.test(c) || ((c === '-' || c === '+' || c === '.') && /[0-9.]/.test(text.charAt(i + 1)))) {
      i += 1;
      while (i < text.length && /[0-9A-Za-z_.]/.test(text.charAt(i))) {
        // exponent sign: 1e-3
        if (/[eE]/.test(text.charAt(i)) && /[+-]/.test(text.charAt(i + 1))) i += 1;
        i += 1;
      }
      out.push({ kind: 'number', from, to: i, text: text.slice(from, i) });
    } else if (IDENT_START.test(c)) {
      i += 1;
      while (i < text.length && IDENT_PART.test(text.charAt(i))) i += 1;
      out.push({ kind: 'ident', from, to: i, text: text.slice(from, i) });
    } else if ('():=,'.includes(c)) {
      i += 1;
      out.push({ kind: 'punct', from, to: i, text: c });
    } else {
      i += 1;
      // Keep a surrogate pair in one token.
      if (/[\uD800-\uDBFF]/.test(c) && i < text.length) i += 1;
      out.push({ kind: 'other', from, to: i, text: text.slice(from, i) });
    }
  }
  return out;
}

function isKind(s: string): s is DirectiveKind {
  return (DIRECTIVE_KINDS as readonly string[]).includes(s);
}

/**
 * Tokenizes one line of text if it is a directive (`//!` after optional
 * indentation), with offsets relative to `lineStart` (the line's offset in
 * the source). Null for any other line.
 */
export function scanDirectiveLine(text: string, lineNo: number, lineStart = 0): DirectiveLine | null {
  const m = /^[ \t]*\/\/!/.exec(text);
  if (m === null) return null;
  const tokens: DirectiveToken[] = [];
  const at = (from: number, to: number): SourceRange => ({ from: lineStart + from, to: lineStart + to });
  const markerEnd = m[0].length;
  tokens.push({ range: at(markerEnd - 3, markerEnd), role: 'marker' });
  const lexemes = lex(text, markerEnd);
  const head = lexemes[0];
  if (head === undefined) return { line: lineNo, kind: null, name: null, tokens };
  let kind: DirectiveKind | null = null;
  if (head.kind === 'ident' && head.text.startsWith('lux.')) {
    const k = head.text.slice(4);
    kind = isKind(k) ? k : null;
    tokens.push({ range: at(head.from, head.to), role: kind === null ? 'unknown' : 'kind' });
  } else {
    // Legacy `@param` / `@kind` (E0701 with a migration hint) or free text after `//!`.
    const legacy = /^@\w*/.exec(text.slice(head.from));
    const end = legacy === null ? head.to : head.from + legacy[0].length;
    tokens.push({ range: at(head.from, end), role: 'unknown' });
    return { line: lineNo, kind: null, name: null, tokens };
  }
  let name: string | null = null;
  let expectName = kind === 'param' || kind === 'input' || kind === 'output';
  // Paren context: what the identifiers inside `( … )` are.
  let parens = 0;
  for (let i = 1; i < lexemes.length; i++) {
    const t = lexemes[i];
    if (t === undefined) continue;
    const prev = lexemes[i - 1];
    const next = lexemes[i + 1];
    const range = at(t.from, t.to);
    switch (t.kind) {
      case 'string':
        tokens.push({ range, role: 'string' });
        break;
      case 'number':
      case 'color':
        tokens.push({ range, role: 'number' });
        break;
      case 'punct':
        if (t.text === '(') parens += 1;
        else if (t.text === ')') parens = Math.max(0, parens - 1);
        tokens.push({ range, role: 'punct' });
        break;
      case 'other':
        tokens.push({ range, role: 'unknown' });
        break;
      case 'ident': {
        if (kind === null) {
          tokens.push({ range, role: 'unknown' });
        } else if (expectName) {
          expectName = false;
          name = t.text;
          tokens.push({ range, role: 'name' });
        } else if (parens > 0) {
          // enum variants, curve names, units
          tokens.push({ range, role: 'type' });
        } else if (prev?.text === ':') {
          tokens.push({ range, role: 'type' });
        } else if (prev?.text === '=') {
          tokens.push({ range, role: t.text === 'true' || t.text === 'false' ? 'number' : 'type' });
        } else if (next?.text === '(' || next?.text === '=') {
          tokens.push({ range, role: 'attr' });
        } else {
          tokens.push({ range, role: 'unknown' });
        }
        break;
      }
    }
  }
  return { line: lineNo, kind, name, tokens };
}

/** Every directive line of `source`, in order. */
export function scanDirectives(source: string): readonly DirectiveLine[] {
  const out: DirectiveLine[] = [];
  let start = 0;
  let line = 1;
  for (;;) {
    const nl = source.indexOf('\n', start);
    const end = nl < 0 ? source.length : nl;
    const d = scanDirectiveLine(source.slice(start, end), line, start);
    if (d !== null) out.push(d);
    if (nl < 0) break;
    start = nl + 1;
    line += 1;
  }
  return out;
}

/** Members of the source's `struct Params { … }` (local parse for `params.` completions), in order. */
export function paramsMembers(source: string): readonly { readonly name: string; readonly type: string }[] {
  const m = /\bstruct\s+Params\s*\{([^}]*)\}/.exec(stripComments(source));
  if (m === null) return [];
  const out: { name: string; type: string }[] = [];
  for (const part of (m[1] ?? '').split(/[,;\n]/)) {
    const mm = /^\s*(?:@\w+(?:\([^)]*\))?\s*)*([A-Za-z_]\w*)\s*:\s*([^\s].*?)\s*$/.exec(part);
    if (mm?.[1] !== undefined && mm[2] !== undefined) out.push({ name: mm[1], type: mm[2] });
  }
  return out;
}

/** `source` with comments blanked (same length; nested block comments). */
export function stripComments(source: string): string {
  let out = '';
  let depth = 0;
  let i = 0;
  while (i < source.length) {
    const two = source.slice(i, i + 2);
    if (depth === 0 && two === '//') {
      const nl = source.indexOf('\n', i);
      const end = nl < 0 ? source.length : nl;
      out += ' '.repeat(end - i);
      i = end;
    } else if (two === '/*') {
      depth += 1;
      out += '  ';
      i += 2;
    } else if (depth > 0 && two === '*/') {
      depth -= 1;
      out += '  ';
      i += 2;
    } else {
      const c = source.charAt(i);
      out += depth > 0 && c !== '\n' ? ' ' : c;
      i += 1;
    }
  }
  return out;
}
