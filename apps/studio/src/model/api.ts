/**
 * Engine API additions M1c needs (docs/dev/M1c-frontend.md §5) that are not
 * generated as-is into `src/gen/proto.ts`.
 *
 * Migration rule (backend agent): when a type is generated
 * (`LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`), it is deleted
 * here and re-exported from `@/gen/proto` in `src/model/index.ts` under the same
 * name. B1–B9 are generated; what remains is
 * - `SelectionResolveResult`: the generated union carries `ok: boolean` (serde
 *   has no boolean tags), so it is narrowed here into a discriminated union
 *   built from the generated variants — `tsc` still flags any drift.
 *
 * B10 clip slots and the D1 `meters` topic are generated now (M1c A2) and
 * re-exported from `@/gen/proto` in `src/model/index.ts`.
 *
 * Owner: backend agent.
 */

import { type SelectionRejected, type SelectionResolved } from '@/gen/proto';

import { type Json } from './json';

// ---- B3 `stage.selection.resolve` result, narrowed on `ok` ---------------------------------

/** `stage.selection.resolve` result; `ok` discriminates (the engine sends `true` / `false`). */
export type SelectionResolveResult =
  | (Omit<SelectionResolved, 'ok' | 'expr'> & {
      readonly ok: true;
      /** The parsed AST, ready to be written into the Document. */
      readonly expr: Json;
    })
  | (Omit<SelectionRejected, 'ok'> & { readonly ok: false });
