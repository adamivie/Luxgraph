/**
 * Completions (07 §8.11, docs/dev/M1c-B3.md §3.3): inside `//! lux.` lines the
 * directive grammar (kinds, param types, attributes with snippets such as
 * `range(${0}, ${1})`, units, curves); elsewhere WGSL keywords, types,
 * builtins, the prelude (`LuxCtx` fields after `ctx.`) and the source's own
 * `Params` members after `params.`. Purely local; no engine round trip.
 *
 * Owner: editor agent.
 */

import { type Extension } from '@codemirror/state';

export function shaderCompletions(): Extension {
  throw new Error('owner: editor agent');
}
