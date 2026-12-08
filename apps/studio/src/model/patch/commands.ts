/**
 * Patch edits (07 §11.3, 09 C.2/C.4): drag-to-patch, reorder, unpatch, pin or
 * auto start addresses, port addressing, colour order and the controller-wide
 * toggles (`port_alignment`, `split_pixels`). Each builder returns the
 * commands of ONE undoable envelope plus the optimistic prediction for the
 * pending overlay (07 §4.5): drags show the run ghosted at its target until
 * the patch confirms.
 *
 * Ports are addressed by their physical number (`Port.index`, 0-based storage)
 * in stage commands, and by array position in `Set` paths (the engine's
 * `/stage/controllers/{c}/ports/{pos}/…`, ERRATA E3); `portPosition` maps one to
 * the other the way `lux-commands` does (`ports.iter().position(|p| p.index == n)`).
 *
 * Owner: patch agent.
 */

import { type Command } from '@/net';

import { type EntityId, type Json } from '../json';
import { type RunRef, stageCommand, stageSet } from '../stage/commands';
import { type Controller, type PortRun, type StartAddress } from '../stage/doc';

export interface PatchEdit {
  readonly label: string;
  readonly commands: readonly Command[];
  /** Applies the predicted result to a draft of the canonical document (immer). */
  readonly predict: (draft: unknown) => void;
}

export interface DropTarget {
  readonly controller: EntityId;
  readonly port: number;
  /** Insert position in the port's runs (`len` appends). */
  readonly index: number;
}

// ------------------------------------------------------------------ draft helpers

type MutRec = Record<string, unknown>;

function mrec(v: unknown): MutRec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as MutRec) : null;
}

/** JSON-pointer escaping of one segment. */
export function escSeg(s: string): string {
  return s.replace(/~/g, '~0').replace(/\//g, '~1');
}

function controllerDraft(draft: unknown, controller: EntityId): MutRec | null {
  return mrec(mrec(mrec(mrec(draft)?.['stage'])?.['controllers'])?.[controller]);
}

/** Array position of physical port `port` among `ports` (a missing `index` reads as the position). */
export function portPosition(ports: readonly unknown[], port: number): number {
  return ports.findIndex((p, i) => {
    const idx = mrec(p)?.['index'];
    return (typeof idx === 'number' ? idx : i) === port;
  });
}

/** The `runs` array of a port in a draft, created when the port has none yet. */
function runsDraft(draft: unknown, controller: EntityId, port: number): unknown[] | null {
  const ports = controllerDraft(draft, controller)?.['ports'];
  if (!Array.isArray(ports)) return null;
  const p = mrec(ports[portPosition(ports, port)]);
  if (p === null) return null;
  if (!Array.isArray(p['runs'])) p['runs'] = [];
  return p['runs'] as unknown[];
}

function clampIndex(i: number, len: number): number {
  return Math.max(0, Math.min(len, Math.trunc(i)));
}

function insertRuns(draft: unknown, to: DropTarget, runs: readonly PortRun[]): void {
  const list = runsDraft(draft, to.controller, to.port);
  if (list === null) return;
  list.splice(clampIndex(to.index, list.length), 0, ...runs.map((r) => structuredClone(r)));
}

// ------------------------------------------------------------------ builders

/**
 * A whole string in the engine's canonical form: an Auto start is left out (the engine stores
 * `PortRun::String.start` only when pinned and refuses a payload with members its stored form
 * does not have).
 */
function stringRun(prop: EntityId, string: number): PortRun {
  return { String: { emitter: { Prop: prop }, string, nodes: null, mirror: false } };
}

/** A prop's strings, or one string, dropped onto a port strip (`PatchRun` per string). */
export function patchProp(prop: EntityId, strings: readonly number[], to: DropTarget): PatchEdit {
  const runs = strings.map((s) => stringRun(prop, s));
  return {
    label: strings.length === 1 ? 'Patch string' : `Patch ${String(strings.length)} strings`,
    commands: runs.map((run, i) =>
      stageCommand({ op: 'patch_run', controller: to.controller, port: to.port, index: to.index + i, run }),
    ),
    predict: (draft) => {
      insertRuns(draft, to, runs);
    },
  };
}

export function patchRun(run: PortRun, to: DropTarget): PatchEdit {
  return {
    label: 'Gap' in run ? 'Add gap' : 'Patch run',
    commands: [stageCommand({ op: 'patch_run', controller: to.controller, port: to.port, index: to.index, run })],
    predict: (draft) => {
      insertRuns(draft, to, [run]);
    },
  };
}

export function moveRun(from: RunRef, to: RunRef): PatchEdit {
  return {
    label: 'Move run',
    commands: [stageCommand({ op: 'move_run', from, to })],
    predict: (draft) => {
      const src = runsDraft(draft, from.controller, from.port);
      if (src === null || from.index < 0 || from.index >= src.length) return;
      const [moved] = src.splice(from.index, 1);
      const dst = runsDraft(draft, to.controller, to.port);
      // `to.index` counts after the removal (lux-commands `MoveRun`).
      if (dst === null) {
        src.splice(from.index, 0, moved);
        return;
      }
      dst.splice(clampIndex(to.index, dst.length), 0, moved);
    },
  };
}

export function unpatchRun(run: RunRef): PatchEdit {
  return {
    label: 'Unpatch run',
    commands: [stageCommand({ op: 'unpatch_run', controller: run.controller, port: run.port, index: run.index })],
    predict: (draft) => {
      const list = runsDraft(draft, run.controller, run.port);
      if (list !== null && run.index >= 0 && run.index < list.length) list.splice(run.index, 1);
    },
  };
}

export function setStartAddress(run: RunRef, start: StartAddress): PatchEdit {
  return {
    label: start.kind === 'auto' ? 'Set start address to Auto' : 'Pin start address',
    commands: [stageCommand({ op: 'set_start_address', run, start })],
    predict: (draft) => {
      const r = mrec(mrec(runsDraft(draft, run.controller, run.port)?.[run.index])?.['String']);
      if (r !== null) r['start'] = { ...start };
    },
  };
}

function layoutPath(controller: EntityId, field: string): string {
  return `/stage/controllers/${escSeg(controller)}/output/protocol/layout/${field}`;
}

function predictLayout(draft: unknown, controller: EntityId, field: string, value: Json): void {
  const protocol = mrec(mrec(controllerDraft(draft, controller)?.['output'])?.['protocol']);
  if (protocol === null) return;
  const layout = mrec(protocol['layout']) ?? {};
  layout[field] = value;
  protocol['layout'] = layout;
}

/** "Each port starts a new universe" toolbar toggle (`UniverseLayout.port_alignment`). */
export function setPortAlignment(controller: EntityId, newUniverse: boolean): PatchEdit {
  const value = newUniverse ? 'new_universe' : 'continue';
  return {
    label: newUniverse ? 'Each port starts a new universe' : 'Ports continue in the same universe',
    commands: [stageSet(layoutPath(controller, 'port_alignment'), value)],
    predict: (draft) => {
      predictLayout(draft, controller, 'port_alignment', value);
    },
  };
}

/** "Split pixels across universes" toolbar toggle (`UniverseLayout.split_pixels`). */
export function setSplitPixels(controller: EntityId, split: boolean): PatchEdit {
  return {
    label: split ? 'Split pixels across universes' : 'Keep pixels within one universe',
    commands: [stageSet(layoutPath(controller, 'split_pixels'), split)],
    predict: (draft) => {
      predictLayout(draft, controller, 'split_pixels', split);
    },
  };
}

/**
 * Port fields the port inspector writes (03 `Port` wiring/addressing and the
 * 04 `PortOutput` fields it embeds, ERRATA E3).
 */
export type PortField =
  | 'ic'
  | 'color_order'
  | 'null_pixels_start'
  | 'null_pixels_end'
  | 'reverse'
  | 'addressing'
  | 'max_pixels'
  | 'output/brightness'
  | 'output/max_current_a';

const PORT_FIELD_LABELS: Readonly<Record<PortField, string>> = {
  ic: 'IC',
  color_order: 'colour order',
  null_pixels_start: 'null pixels at start',
  null_pixels_end: 'null pixels at end',
  reverse: 'reverse',
  addressing: 'addressing',
  max_pixels: 'pixel capacity',
  'output/brightness': 'brightness',
  'output/max_current_a': 'fuse current',
};

/** Port inspector field write (`/stage/controllers/{c}/ports/{pos}/…`, ERRATA E3); `null` for an unknown port. */
export function setPortField(controller: Controller, port: number, field: PortField, value: Json): PatchEdit | null {
  const pos = controller.ports.findIndex((p) => p.index === port);
  if (pos < 0) return null;
  const path = `/stage/controllers/${escSeg(controller.id)}/ports/${String(pos)}/${field}`;
  return {
    label: `Set ${PORT_FIELD_LABELS[field]} of ${controller.name} port ${String(port + 1)}`,
    commands: [stageSet(path, value)],
    predict: (draft) => {
      const ports = controllerDraft(draft, controller.id)?.['ports'];
      if (!Array.isArray(ports)) return;
      let target = mrec(ports[portPosition(ports, port)]);
      const segs = field.split('/');
      const last = segs.pop();
      for (const s of segs) {
        if (target === null) return;
        const next = mrec(target[s]) ?? {};
        target[s] = next;
        target = next;
      }
      if (target !== null && last !== undefined) target[last] = structuredClone(value);
    },
  };
}
