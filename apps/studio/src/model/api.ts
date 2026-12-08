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
 *   built from the generated variants — `tsc` still flags any drift;
 * - B10 clip slots and the D1 `meters` topic, owned by the M1d mixer work and
 *   written here verbatim from the §5 table until they are generated.
 *
 * Owner: backend agent.
 */

import { type SelectionRejected, type SelectionResolved } from '@/gen/proto';

import { type EntityId, type Json } from './json';

// ---- B3 `stage.selection.resolve` result, narrowed on `ok` ---------------------------------

/** `stage.selection.resolve` result; `ok` discriminates (the engine sends `true` / `false`). */
export type SelectionResolveResult =
  | (Omit<SelectionResolved, 'ok' | 'expr'> & {
      readonly ok: true;
      /** The parsed AST, ready to be written into the Document. */
      readonly expr: Json;
    })
  | (Omit<SelectionRejected, 'ok'> & { readonly ok: false });

// ---- B10 clip slots ------------------------------------------------------------------------

export interface ClipLaunchParams {
  readonly track: EntityId;
  readonly slot: number;
}

export interface ClipStopParams {
  /** Absent = stop all tracks. */
  readonly track?: EntityId;
}

export interface TrackClipState {
  readonly track: EntityId;
  readonly playing: number | null;
  readonly queued: number | null;
}

export interface ClipsStateMsg {
  readonly epoch: number;
  readonly tracks: readonly TrackClipState[];
}

// ---- D1 `meters` topic (owned by the M1d mixer work; consumed by Perform) -----------------

export interface MeterLevels {
  /** Mean luminance 0…1 (no cap; values above 1 indicate HDR content before output). */
  readonly mean: number;
  readonly peak: number;
  /** Average colour as linear RGB 0…1. */
  readonly color: readonly [number, number, number];
}

export interface MeterStrip {
  /** Doc path of the strip (`mixer.tracks.<id>`, `mixer.buses.<id>`). */
  readonly path: string;
  readonly levels: MeterLevels;
}

export interface MetersMsg {
  readonly epoch: number;
  readonly strips: readonly MeterStrip[];
  readonly master_pre: MeterLevels;
  readonly master_post: MeterLevels;
}
