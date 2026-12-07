/**
 * Read model of the stage for the editors: validates the untrusted mirror JSON
 * (`/stage`) into `StageDoc` (serde defaults applied, invalid entries dropped
 * and reported) and derives the views the editors render: the props tree by
 * assembly, the emitter order with unlisted props appended by id (03 K3),
 * per-prop model summaries, tags, groups, canvases and bookmarks.
 *
 * Memoised per mirror object identity: immer structural sharing keeps
 * unchanged subtrees identical, so a patch to one prop re-derives one entry.
 *
 * Owner: stage agent.
 */

import { type EntityId } from '../json';
import { type Assembly, type EmitterId, type Prop, type PropModelType, type StageDoc } from './doc';

export interface ReadIssue {
  /** JSON Pointer of the offending value. */
  readonly path: string;
  readonly message: string;
}

export interface StageRead {
  readonly doc: StageDoc;
  /** Entries dropped or defaulted while reading (shown in the diagnostics panel in dev builds). */
  readonly issues: readonly ReadIssue[];
}

/** One row of the props list (07 §9.7): a prop or an assembly, nested by `parent`. */
export type PropsTreeNode =
  | {
      readonly kind: 'assembly';
      readonly assembly: Assembly;
      readonly children: readonly PropsTreeNode[];
    }
  | {
      readonly kind: 'prop';
      readonly prop: Prop;
      /** Position in the effective emitter order (PixelTable order). */
      readonly order: number;
      readonly model: PropModelType;
      /** Model nodes incl. hidden (from the model parameters; the engine's count wins once compiled). */
      readonly nodes: number;
    };

export interface PropSummary {
  readonly id: EntityId;
  readonly name: string;
  readonly model: PropModelType;
  readonly nodes: number;
  readonly strings: number;
  readonly locked: boolean;
  readonly enabled: boolean;
  readonly tags: readonly string[];
}

/** Validates `/stage` of the mirror. Never throws on bad data; reports issues instead. */
export function readStage(_stageJson: unknown): StageRead {
  throw new Error('owner: stage agent');
}

/** The effective emitter order: `emitter_order` (existing props, first occurrence), then unlisted props by id. */
export function effectiveEmitterOrder(_doc: StageDoc): readonly EmitterId[] {
  throw new Error('owner: stage agent');
}

/** The props list tree (assemblies first-level, then unparented props in emitter order). */
export function propsTree(_doc: StageDoc): readonly PropsTreeNode[] {
  throw new Error('owner: stage agent');
}

export function summarizeProp(_prop: Prop): PropSummary {
  throw new Error('owner: stage agent');
}

/** Every tag in use, sorted, with usage counts (tag chips autocomplete, filter). */
export function tagIndex(_doc: StageDoc): ReadonlyMap<string, number> {
  throw new Error('owner: stage agent');
}
