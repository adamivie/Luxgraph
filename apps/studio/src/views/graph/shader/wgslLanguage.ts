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
 *
 * Owner: editor agent.
 */

import { type Extension } from '@codemirror/state';

/** The WGSL language support (language + highlight style). */
export function wgsl(): Extension {
  throw new Error('owner: editor agent');
}
