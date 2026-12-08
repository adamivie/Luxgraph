/**
 * Stage edits through `EngineSync`: typed `StageCommand`s and `Set`s with
 * predictions, and gestures (01 §6.5: `gesture.begin` → `cmd.apply {group}`…
 * → `gesture.end`) so every drag or field scrub is one undo entry.
 * Geometry vs topology is decided by the engine per path (`classifyStagePath`
 * mirrors it for the pending UI): transforms and sizes only re-place pixels,
 * node counts rebuild the table.
 *
 * Owner: stage agent.
 */

import { type Draft } from 'immer';

import { type Json, type StageCommand, stageCommand, stageSet, type Transform3 } from '@/model';
import { type Command, type GroupRef } from '@/net';
import { reportFailure, type ShellServices } from '@/shell';
import { type CanonicalDoc, newGestureId } from '@/state';

type Predict = (draft: Draft<CanonicalDoc>) => void;

export interface StageEditOptions {
  readonly predict?: Predict;
  readonly group?: GroupRef;
  /** Swallow the failure toast (callers that report themselves). */
  readonly quiet?: boolean;
}

function rec(v: unknown): Record<string, unknown> | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

/** Writes `value` at a `/stage/…` pointer of a draft (creating nothing: missing parents are skipped). */
export function writeStage(draft: Draft<CanonicalDoc>, path: string, value: unknown): void {
  const segs = path
    .split('/')
    .slice(1)
    .map((s) => s.replace(/~1/g, '/').replace(/~0/g, '~'));
  let cur: unknown = draft;
  for (let i = 0; i < segs.length - 1; i += 1) {
    const r = rec(cur);
    if (r === null) return;
    cur = r[segs[i] ?? ''];
  }
  const last = segs[segs.length - 1];
  const r = rec(cur);
  if (r !== null && last !== undefined) r[last] = value;
}

export function esc(id: string): string {
  return id.replace(/~/g, '~0').replace(/\//g, '~1');
}

/** Sends commands; resolves `true` when the engine applied them. */
export async function applyStage(
  services: ShellServices,
  commands: readonly (StageCommand | Command)[],
  label: string,
  opts: StageEditOptions = {},
): Promise<boolean> {
  const sync = services.host.connection?.sync;
  if (sync === undefined) {
    services.toasts.push({ severity: 'warn', message: `${label}: not connected to the engine.`, key: 'stage:offline' });
    return false;
  }
  const wire = commands.map((c) => ('op' in c ? stageCommand(c) : c));
  try {
    await sync.submit({
      commands: wire,
      label,
      ...(opts.predict === undefined ? {} : { predict: opts.predict }),
      ...(opts.group === undefined ? {} : { group: opts.group }),
    });
    return true;
  } catch (err) {
    if (opts.quiet !== true) reportFailure(services.toasts, err, label);
    return false;
  }
}

/** A `Set` on a stage path, predicted locally. */
export function setStage(
  services: ShellServices,
  path: string,
  value: Json,
  label: string,
  group?: GroupRef,
): Promise<boolean> {
  return applyStage(services, [stageSet(path, value)], label, {
    predict: (d) => {
      writeStage(d, path, value);
    },
    ...(group === undefined ? {} : { group }),
  });
}

/** `SetTransform` with the transforms predicted into the view. */
export function setTransforms(
  services: ShellServices,
  props: readonly string[],
  transforms: readonly Transform3[],
  label: string,
  group?: GroupRef,
): Promise<boolean> {
  return applyStage(services, [{ op: 'set_transform', props, transforms }], label, {
    predict: (d) => {
      props.forEach((id, i) => {
        const t = transforms[i];
        if (t !== undefined) writeStage(d, `/stage/props/${esc(id)}/transform`, t);
      });
    },
    ...(group === undefined ? {} : { group }),
  });
}

export interface StageGesture {
  readonly id: number;
  readonly group: GroupRef;
  /**
   * Ends the gesture: `commit` seals the grouped commands as one undo entry;
   * `false` only releases it (callers revert by sending the start values first).
   */
  readonly end: (commit: boolean) => Promise<void>;
}

/** Opens a gesture for a drag/scrub; `null` when not connected. */
export function beginGesture(services: ShellServices): StageGesture | null {
  const client = services.host.connection?.client;
  if (client === undefined) return null;
  const id = newGestureId();
  const begun = client.request('gesture.begin', { gesture: id, paths: [] }).then(
    () => true,
    () => false,
  );
  let ended = false;
  return {
    id,
    group: { gesture: id },
    end: async (commit) => {
      if (ended) return;
      ended = true;
      if (!(await begun)) return;
      try {
        await client.request('gesture.end', { gesture: id, commit });
      } catch (err) {
        reportFailure(services.toasts, err, commit ? 'Finish edit' : 'Cancel edit');
      }
    },
  };
}

/** A fresh entity id (the Studio supplies ids so it can predict, 01 §6.1 rule 3). */
export function newEntityId(prefix: string): string {
  const rnd = crypto.getRandomValues(new Uint32Array(2));
  return `${prefix}_${(rnd[0] ?? 0).toString(36)}${(rnd[1] ?? 0).toString(36)}`;
}
