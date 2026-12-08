/**
 * Completions (07 §8.11, docs/dev/M1c-B3.md §3.3): inside `//! lux.` lines the
 * directive grammar (kinds, param types, attributes with snippets such as
 * `range(${0}, ${1})`, units, curves); elsewhere WGSL keywords, types,
 * builtins, the prelude (`LuxCtx` fields after `ctx.`) and the source's own
 * `Params` members after `params.`. Purely local; no engine round trip.
 */

import {
  autocompletion,
  type Completion,
  type CompletionContext,
  type CompletionResult,
  snippetCompletion,
} from '@codemirror/autocomplete';
import { type Extension } from '@codemirror/state';

import {
  DIRECTIVE_KINDS,
  LUX_CTX_FIELDS,
  LUX_FRAME_FIELDS,
  NODE_ATTRS,
  PARAM_CURVES,
  PARAM_TYPES,
  PARAM_UNITS,
  paramsMembers,
  PRELUDE_FUNCTIONS,
  PRELUDE_GLOBALS,
  PRELUDE_INTRINSICS,
  PRELUDE_TYPES,
  type PreludeEntry,
} from '@/model';

import { WGSL_ATOMS, WGSL_BUILTINS, WGSL_KEYWORDS, WGSL_MODIFIERS, WGSL_TYPES } from './wgslLanguage';

const KIND_DOC: Readonly<Record<string, string>> = {
  node: 'Node name, category, doc and loop limits.',
  param: 'A parameter: names a member of struct Params.',
  input: 'An input port: a texture (or a frame in Pixel shaders).',
  output: 'The Image output texture and its size.',
};

const DIRECTIVE_KIND_OPTIONS: readonly Completion[] = DIRECTIVE_KINDS.map((k) =>
  snippetCompletion(
    k === 'node'
      ? 'lux.node name="${Name}"'
      : k === 'param'
        ? 'lux.param ${name} : ${f32} = ${0}'
        : k === 'input'
          ? 'lux.input ${name} : ${texture}'
          : 'lux.output out : texture size(${512}, ${512})',
    { label: `lux.${k}`, type: 'keyword', info: KIND_DOC[k] ?? '' },
  ),
);

const PARAM_TYPE_OPTIONS: readonly Completion[] = PARAM_TYPES.map((t) => ({ label: t, type: 'type' }));
const INPUT_TYPE_OPTIONS: readonly Completion[] = [
  { label: 'texture', type: 'type', info: 'A texture input; matches a texture_2d<f32> global of the same name.' },
  { label: 'frame', type: 'type', info: 'A frame input (Pixel only); read with lux_load(NAME, j).' },
];

const PARAM_ATTR_OPTIONS: readonly Completion[] = [
  snippetCompletion('range(${0}, ${1})', { label: 'range', type: 'property', info: 'Slider range (not a cap).' }),
  snippetCompletion('curve(${linear})', { label: 'curve', type: 'property', info: 'linear, log or exp.' }),
  snippetCompletion('label("${Label}")', { label: 'label', type: 'property' }),
  snippetCompletion('unit(${s})', { label: 'unit', type: 'property', info: PARAM_UNITS.join(', ') }),
  snippetCompletion('doc("${text}")', { label: 'doc', type: 'property' }),
];

const NODE_ATTR_OPTIONS: readonly Completion[] = NODE_ATTRS.map((a) =>
  snippetCompletion(a === 'loop_limit' || a === 'loop_budget' ? `${a}=\${4096}` : `${a}="\${}"`, {
    label: a,
    type: 'property',
  }),
);

const INPUT_ATTR_OPTIONS: readonly Completion[] = [
  snippetCompletion('canvas(${default})', { label: 'canvas', type: 'property', info: 'UV space of lux_sample.' }),
];
const OUTPUT_ATTR_OPTIONS: readonly Completion[] = [
  snippetCompletion('size(${512}, ${512})', { label: 'size', type: 'property', info: 'Texture size in texels.' }),
];

function entry(e: PreludeEntry, type: string): Completion {
  return { label: e.name, type, detail: e.detail, info: e.doc };
}

const WGSL_OPTIONS: readonly Completion[] = [
  ...WGSL_KEYWORDS.map((k) => ({ label: k, type: 'keyword' })),
  ...WGSL_ATOMS.map((k) => ({ label: k, type: 'constant' })),
  ...WGSL_MODIFIERS.map((k) => ({ label: k, type: 'keyword', boost: -2 })),
  ...WGSL_TYPES.map((t) => ({ label: t, type: 'type', boost: -1 })),
  ...PRELUDE_TYPES.map((t) => ({ label: t, type: 'type', info: 'LuxGraph prelude' })),
  ...WGSL_BUILTINS.map((b) => ({ label: b, type: 'function', boost: -1 })),
  ...PRELUDE_FUNCTIONS.map((e) => entry(e, 'function')),
  ...PRELUDE_INTRINSICS.map((e) => entry(e, 'function')),
  ...PRELUDE_GLOBALS.map((e) => entry(e, 'variable')),
];

const CTX_OPTIONS: readonly Completion[] = LUX_CTX_FIELDS.map((e) => entry(e, 'property'));
const FRAME_OPTIONS: readonly Completion[] = LUX_FRAME_FIELDS.map((e) => entry(e, 'property'));

/** Completions on a `//!` line, given the text before the cursor. */
function directiveOptions(before: string, pos: number): CompletionResult | null {
  const body = before.replace(/^[ \t]*\/\/![ \t]*/, '');
  const word = /[A-Za-z_.%]*$/.exec(before)?.[0] ?? '';
  const from = pos - word.length;
  if (/^[A-Za-z_.]*$/.test(body)) return { from, options: DIRECTIVE_KIND_OPTIONS, validFor: /^[A-Za-z_.]*$/ };
  const kind = /^lux\.(\w+)/.exec(body)?.[1] ?? null;
  // Inside an open paren: curve names and units.
  const open = /(\w+)\(\s*[A-Za-z_%]*$/.exec(body);
  if (open !== null) {
    const values =
      open[1] === 'curve' ? PARAM_CURVES : open[1] === 'unit' ? PARAM_UNITS : open[1] === 'canvas' ? ['default'] : [];
    if (values.length === 0) return null;
    return { from, options: values.map((v) => ({ label: v, type: 'enum' })) };
  }
  if (/:\s*[A-Za-z_]*$/.test(body) && !body.includes('=')) {
    if (kind === 'param') return { from, options: PARAM_TYPE_OPTIONS };
    if (kind === 'input') return { from, options: INPUT_TYPE_OPTIONS };
    if (kind === 'output') return { from, options: [{ label: 'texture', type: 'type' }] };
    return null;
  }
  // After a value or attribute: attribute names (a word just started, or after a space).
  if (!/(^|\s)[A-Za-z_]*$/.test(body)) return null;
  const options =
    kind === 'param'
      ? body.includes('=')
        ? PARAM_ATTR_OPTIONS
        : []
      : kind === 'node'
        ? NODE_ATTR_OPTIONS
        : kind === 'input'
          ? INPUT_ATTR_OPTIONS
          : kind === 'output'
            ? OUTPUT_ATTR_OPTIONS
            : [];
  if (options.length === 0) return null;
  if (word === '' && !explicitSpace(before)) return null;
  return { from, options, validFor: /^\w*$/ };
}

function explicitSpace(before: string): boolean {
  return /\s$/.test(before);
}

/** The completion source (exported for tests). */
export function shaderCompletionSource(context: CompletionContext): CompletionResult | null {
  const line = context.state.doc.lineAt(context.pos);
  const before = line.text.slice(0, context.pos - line.from);
  if (/^[ \t]*\/\/!/.test(before)) {
    const result = directiveOptions(before, context.pos);
    if (result === null) return null;
    if (!context.explicit && result.from === context.pos && !/[\s(:.]$/.test(before)) return null;
    return result;
  }
  // No completions inside ordinary comments.
  if (before.includes('//')) return null;
  const member = /\b(\w+)\.(\w*)$/.exec(before);
  if (member !== null) {
    const from = context.pos - (member[2] ?? '').length;
    const owner = member[1] ?? '';
    if (owner === 'ctx') return { from, options: CTX_OPTIONS, validFor: /^\w*$/ };
    if (owner === 'lux_frame') return { from, options: FRAME_OPTIONS, validFor: /^\w*$/ };
    if (owner === 'params') {
      const members = paramsMembers(context.state.doc.toString());
      if (members.length === 0) return null;
      return {
        from,
        options: members.map((m) => ({ label: m.name, type: 'property', detail: m.type })),
        validFor: /^\w*$/,
      };
    }
    return null;
  }
  const word = context.matchBefore(/[A-Za-z_]\w*/);
  if (word === null && !context.explicit) return null;
  return { from: word?.from ?? context.pos, options: WGSL_OPTIONS, validFor: /^\w*$/ };
}

export function shaderCompletions(): Extension {
  return autocompletion({
    override: [shaderCompletionSource],
    activateOnTyping: true,
    icons: false,
    tooltipClass: () => 'lux-completions',
  });
}
