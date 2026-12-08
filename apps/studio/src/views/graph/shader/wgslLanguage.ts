/**
 * WGSL for CodeMirror 6 (docs/dev/M1c-B3.md §3.3): a `StreamLanguage` with an
 * in-repo tokenizer (no maintained Lezer WGSL grammar exists; the community
 * package is unmaintained since 2023). Keywords, reserved words, types
 * (scalars, vectors, matrices, textures, samplers, atomics, arrays),
 * attributes (`@group`, `@binding`, `@compute`…), builtins and the LuxGraph
 * prelude (`LuxCtx` fields, `lux_sample`, `lux_load`, …), numbers with
 * suffixes, nested block comments (tokenizer state), line comments, and
 * `//! lux.*` directive lines tokenized like `directives.ts` does. Line-based
 * and incremental, so a 10 000-line source stays responsive.
 */

import {
  HighlightStyle,
  LanguageSupport,
  StreamLanguage,
  type StringStream,
  syntaxHighlighting,
} from '@codemirror/language';
import { type Extension } from '@codemirror/state';
import { Tag, tags } from '@lezer/highlight';

import { type DirectiveToken, PRELUDE_NAMES, PRELUDE_TYPES, scanDirectiveLine } from '@/model';

import * as css from './shaderEditor.css';

/** WGSL keywords (W3C WGSL, "Keyword Summary"). */
export const WGSL_KEYWORDS: readonly string[] = [
  'alias',
  'break',
  'case',
  'const',
  'const_assert',
  'continue',
  'continuing',
  'default',
  'diagnostic',
  'discard',
  'else',
  'enable',
  'fn',
  'for',
  'if',
  'let',
  'loop',
  'override',
  'requires',
  'return',
  'struct',
  'switch',
  'var',
  'while',
];

/** Literal keywords. */
export const WGSL_ATOMS: readonly string[] = ['true', 'false'];

/** Address spaces, access modes and other context-dependent names. */
export const WGSL_MODIFIERS: readonly string[] = [
  'function',
  'private',
  'workgroup',
  'uniform',
  'storage',
  'handle',
  'read',
  'write',
  'read_write',
];

/** Reserved words (W3C WGSL §15.3); highlighted as keywords so they are not used as names. */
export const WGSL_RESERVED: readonly string[] = [
  'NULL', 'Self', 'abstract', 'active', 'alignas', 'alignof', 'as', 'asm', 'asm_fragment', 'async',
  'attribute', 'auto', 'await', 'become', 'binding_array', 'cast', 'catch', 'class', 'co_await',
  'co_return', 'co_yield', 'coherent', 'column_major', 'common', 'compile', 'compile_fragment',
  'concept', 'const_cast', 'consteval', 'constexpr', 'constinit', 'crate', 'debugger', 'decltype',
  'delete', 'demote', 'demote_to_helper', 'do', 'dynamic_cast', 'enum', 'explicit', 'export',
  'extends', 'extern', 'external', 'fallthrough', 'filter', 'final', 'finally', 'friend', 'from',
  'fxgroup', 'get', 'goto', 'groupshared', 'highp', 'impl', 'implements', 'import', 'inline',
  'instanceof', 'interface', 'layout', 'lowp', 'macro', 'macro_rules', 'match', 'mediump', 'meta',
  'mod', 'module', 'move', 'mut', 'mutable', 'namespace', 'new', 'nil', 'noexcept', 'noinline',
  'nointerpolation', 'non_coherent', 'noncoherent', 'noperspective', 'null', 'nullptr', 'of',
  'operator', 'package', 'packoffset', 'partition', 'pass', 'patch', 'pixelfragment', 'precise',
  'precision', 'premerge', 'priv', 'protected', 'pub', 'public', 'readonly', 'ref', 'regardless',
  'register', 'reinterpret_cast', 'require', 'resource', 'restrict', 'self', 'set', 'shared',
  'sizeof', 'smooth', 'snorm', 'static', 'static_assert', 'static_cast', 'std', 'subroutine',
  'super', 'target', 'template', 'this', 'thread_local', 'throw', 'trait', 'try', 'type', 'typedef',
  'typeid', 'typename', 'typeof', 'union', 'unless', 'unorm', 'unsafe', 'unsized', 'use', 'using',
  'varying', 'virtual', 'volatile', 'wgsl', 'where', 'with', 'writeonly', 'yield',
]; // prettier-ignore

/** Type names (predeclared types and their aliases). */
export const WGSL_TYPES: readonly string[] = [
  'bool', 'f16', 'f32', 'i32', 'u32', 'vec2', 'vec3', 'vec4', 'mat2x2', 'mat2x3', 'mat2x4', 'mat3x2',
  'mat3x3', 'mat3x4', 'mat4x2', 'mat4x3', 'mat4x4', 'array', 'atomic', 'ptr', 'sampler',
  'sampler_comparison', 'texture_1d', 'texture_2d', 'texture_2d_array', 'texture_3d', 'texture_cube',
  'texture_cube_array', 'texture_multisampled_2d', 'texture_depth_multisampled_2d', 'texture_external',
  'texture_storage_1d', 'texture_storage_2d', 'texture_storage_2d_array', 'texture_storage_3d',
  'texture_depth_2d', 'texture_depth_2d_array', 'texture_depth_cube', 'texture_depth_cube_array',
  'vec2i', 'vec3i', 'vec4i', 'vec2u', 'vec3u', 'vec4u', 'vec2f', 'vec3f', 'vec4f', 'vec2h', 'vec3h',
  'vec4h', 'mat2x2f', 'mat2x3f', 'mat2x4f', 'mat3x2f', 'mat3x3f', 'mat3x4f', 'mat4x2f', 'mat4x3f',
  'mat4x4f', 'mat2x2h', 'mat2x3h', 'mat2x4h', 'mat3x2h', 'mat3x3h', 'mat3x4h', 'mat4x2h', 'mat4x3h',
  'mat4x4h', 'rgba8unorm', 'rgba8snorm', 'rgba8uint', 'rgba8sint', 'rgba16uint', 'rgba16sint',
  'rgba16float', 'r32uint', 'r32sint', 'r32float', 'rg32uint', 'rg32sint', 'rg32float', 'rgba32uint',
  'rgba32sint', 'rgba32float', 'bgra8unorm',
]; // prettier-ignore

/** Builtin functions (W3C WGSL §17). */
export const WGSL_BUILTINS: readonly string[] = [
  'bitcast', 'all', 'any', 'select', 'arrayLength', 'abs', 'acos', 'acosh', 'asin', 'asinh', 'atan',
  'atanh', 'atan2', 'ceil', 'clamp', 'cos', 'cosh', 'countLeadingZeros', 'countOneBits',
  'countTrailingZeros', 'cross', 'degrees', 'determinant', 'distance', 'dot', 'dot4U8Packed',
  'dot4I8Packed', 'exp', 'exp2', 'extractBits', 'faceForward', 'firstLeadingBit', 'firstTrailingBit',
  'floor', 'fma', 'fract', 'frexp', 'insertBits', 'inverseSqrt', 'ldexp', 'length', 'log', 'log2',
  'max', 'min', 'mix', 'modf', 'normalize', 'pow', 'quantizeToF16', 'radians', 'reflect', 'refract',
  'reverseBits', 'round', 'saturate', 'sign', 'sin', 'sinh', 'smoothstep', 'sqrt', 'step', 'tan',
  'tanh', 'transpose', 'trunc', 'dpdx', 'dpdxCoarse', 'dpdxFine', 'dpdy', 'dpdyCoarse', 'dpdyFine',
  'fwidth', 'fwidthCoarse', 'fwidthFine', 'textureDimensions', 'textureGather', 'textureGatherCompare',
  'textureLoad', 'textureNumLayers', 'textureNumLevels', 'textureNumSamples', 'textureSample',
  'textureSampleBias', 'textureSampleCompare', 'textureSampleCompareLevel', 'textureSampleGrad',
  'textureSampleLevel', 'textureSampleBaseClampToEdge', 'textureStore', 'atomicLoad', 'atomicStore',
  'atomicAdd', 'atomicSub', 'atomicMax', 'atomicMin', 'atomicAnd', 'atomicOr', 'atomicXor',
  'atomicExchange', 'atomicCompareExchangeWeak', 'pack4x8snorm', 'pack4x8unorm', 'pack4xI8',
  'pack4xU8', 'pack4xI8Clamp', 'pack4xU8Clamp', 'pack2x16snorm', 'pack2x16unorm', 'pack2x16float',
  'unpack4x8snorm', 'unpack4x8unorm', 'unpack4xI8', 'unpack4xU8', 'unpack2x16snorm',
  'unpack2x16unorm', 'unpack2x16float', 'storageBarrier', 'textureBarrier', 'workgroupBarrier',
  'workgroupUniformLoad', 'subgroupAdd', 'subgroupBroadcast', 'subgroupBallot', 'subgroupElect',
]; // prettier-ignore

/** Highlight tags of the LuxGraph-specific token kinds. */
export const wgslTags = {
  prelude: Tag.define(tags.variableName),
  directive: Tag.define(tags.meta),
  directiveMarker: Tag.define(tags.meta),
  builtin: tags.standard(tags.function(tags.variableName)),
} as const;

const KEYWORDS = new Set([...WGSL_KEYWORDS, ...WGSL_RESERVED]);
const ATOMS = new Set(WGSL_ATOMS);
const MODIFIERS = new Set(WGSL_MODIFIERS);
const TYPES = new Set([...WGSL_TYPES, ...PRELUDE_TYPES]);
const BUILTINS = new Set(WGSL_BUILTINS);

/** Tokenizer state: block-comment nesting and the pending tokens of a directive line. */
export interface WgslState {
  depth: number;
  directive: readonly DirectiveToken[] | null;
  /** Index of the next directive token. */
  next: number;
  /** The previous significant token was `fn` / `struct` / `let` / `var` / `const` / `alias` (the name is a definition). */
  defines: boolean;
  /** The previous significant token was `.` (member access). */
  member: boolean;
  /** Open `{` / `(` / `[` nesting (for indentation). */
  brace: number;
}

const DIRECTIVE_STYLE: Readonly<Record<DirectiveToken['role'], string | null>> = {
  marker: 'luxDirectiveMarker',
  kind: 'luxDirective',
  name: 'definition',
  type: 'typeName',
  attr: 'attributeName',
  string: 'string',
  number: 'number',
  punct: 'punctuation',
  unknown: 'invalid',
};

const NUMBER =
  /^(?:0[xX](?:[0-9a-fA-F]+\.?[0-9a-fA-F]*|\.[0-9a-fA-F]+)(?:[pP][+-]?\d+)?[fhiu]?|(?:\d+\.\d*|\.\d+|\d+)(?:[eE][+-]?\d+)?[fhiu]?)/;
const IDENT = /^[A-Za-z_][A-Za-z0-9_]*/;

function blockComment(stream: StringStream, state: WgslState): string {
  while (!stream.eol()) {
    if (stream.match('/*')) state.depth += 1;
    else if (stream.match('*/')) {
      state.depth -= 1;
      if (state.depth === 0) break;
    } else stream.next();
  }
  return 'blockComment';
}

function directiveToken(stream: StringStream, state: WgslState): string | null {
  const list = state.directive ?? [];
  const t = list[state.next];
  if (t === undefined) {
    stream.skipToEnd();
    return 'lineComment';
  }
  if (stream.pos < t.range.from) {
    stream.pos = t.range.from;
    return 'lineComment';
  }
  stream.pos = Math.max(t.range.to, stream.pos + 1);
  state.next += 1;
  return DIRECTIVE_STYLE[t.role];
}

/** One WGSL token (the StreamParser `token` function). */
export function wgslToken(stream: StringStream, state: WgslState): string | null {
  if (stream.sol()) {
    state.directive = null;
    state.next = 0;
    if (state.depth === 0) {
      const d = scanDirectiveLine(stream.string, 0, 0);
      if (d !== null) state.directive = d.tokens;
    }
  }
  if (state.directive !== null) return directiveToken(stream, state);
  if (state.depth > 0) return blockComment(stream, state);
  if (stream.eatSpace()) return null;
  if (stream.match('//')) {
    stream.skipToEnd();
    return 'lineComment';
  }
  if (stream.match('/*')) {
    state.depth = 1;
    return blockComment(stream, state);
  }
  const wasMember = state.member;
  const wasDefines = state.defines;
  state.member = false;
  state.defines = false;
  if (stream.match('@')) {
    stream.match(IDENT);
    return 'attributeName';
  }
  if (stream.match(NUMBER)) return 'number';
  const word = stream.match(IDENT);
  if (word !== null && word !== true && word !== false) {
    const w = word[0];
    if (wasMember) return 'propertyName';
    if (KEYWORDS.has(w)) {
      state.defines =
        w === 'fn' ||
        w === 'struct' ||
        w === 'let' ||
        w === 'var' ||
        w === 'const' ||
        w === 'alias' ||
        w === 'override';
      return 'keyword';
    }
    if (ATOMS.has(w)) return 'bool';
    if (TYPES.has(w)) return 'typeName';
    if (MODIFIERS.has(w) && !wasDefines) return 'modifier';
    if (PRELUDE_NAMES.has(w)) return 'luxPrelude';
    if (wasDefines) return 'definition';
    if (BUILTINS.has(w) && stream.match(/^\s*\(/, false) !== null) return 'luxBuiltin';
    if (stream.match(/^\s*\(/, false) !== null) return 'function';
    return 'variableName';
  }
  if (stream.match('->')) return 'punctuation';
  const ch = stream.next() ?? '';
  if (ch === '.') {
    state.member = true;
    return 'punctuation';
  }
  if ('{(['.includes(ch)) state.brace += 1;
  else if ('})]'.includes(ch)) state.brace = Math.max(0, state.brace - 1);
  if ('{}()[];,:<>'.includes(ch)) return 'punctuation';
  return 'operator';
}

/** The tokenizer state at the start of a document. */
export function wgslStartState(): WgslState {
  return { depth: 0, directive: null, next: 0, defines: false, member: false, brace: 0 };
}

/** The WGSL stream language. */
export const wgslLanguage = StreamLanguage.define<WgslState>({
  name: 'wgsl',
  startState: wgslStartState,
  copyState: (s) => ({ ...s }),
  token: wgslToken,
  blankLine: (s) => {
    s.directive = null;
    s.member = false;
  },
  tokenTable: {
    luxPrelude: wgslTags.prelude,
    luxDirective: wgslTags.directive,
    luxDirectiveMarker: wgslTags.directiveMarker,
    luxBuiltin: wgslTags.builtin,
    definition: tags.definition(tags.variableName),
    function: tags.function(tags.variableName),
    modifier: tags.modifier,
    bool: tags.bool,
  },
  languageData: {
    commentTokens: { line: '//', block: { open: '/*', close: '*/' } },
    closeBrackets: { brackets: ['(', '[', '{', '"'] },
    indentOnInput: /^\s*[}\]]$/,
  },
  indent: (state, textAfter, cx) => {
    if (state.depth > 0) return null;
    const closes = /^\s*[}\])]/.test(textAfter) ? 1 : 0;
    return Math.max(0, state.brace - closes) * cx.unit;
  },
});

/** The highlight style: tags → token classes from `shaderEditor.css.ts` (colours are tokens). */
export const wgslHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.definitionKeyword], class: css.syntax.keyword },
  { tag: tags.modifier, class: css.syntax.keyword },
  { tag: [tags.typeName, tags.className], class: css.syntax.type },
  { tag: tags.attributeName, class: css.syntax.attribute },
  { tag: wgslTags.builtin, class: css.syntax.builtin },
  { tag: tags.function(tags.variableName), class: css.syntax.function },
  { tag: wgslTags.prelude, class: css.syntax.prelude },
  { tag: [tags.number, tags.bool], class: css.syntax.number },
  { tag: tags.string, class: css.syntax.string },
  { tag: [tags.lineComment, tags.blockComment, tags.comment], class: css.syntax.comment },
  { tag: wgslTags.directive, class: css.syntax.directive },
  { tag: wgslTags.directiveMarker, class: css.syntax.directiveMarker },
  { tag: tags.definition(tags.variableName), class: css.syntax.definition },
  { tag: tags.propertyName, class: css.syntax.variable },
  { tag: tags.variableName, class: css.syntax.variable },
  { tag: [tags.punctuation, tags.operator], class: css.syntax.punctuation },
  { tag: tags.invalid, class: css.syntax.invalid },
]);

/** The WGSL language support (language + highlight style). */
export function wgsl(): Extension {
  return [new LanguageSupport(wgslLanguage), syntaxHighlighting(wgslHighlightStyle)];
}
