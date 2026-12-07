/**
 * Patch edits (07 §11.3, 09 C.2/C.4): drag-to-patch, reorder, unpatch, pin or
 * auto start addresses, port addressing, colour order and the controller-wide
 * toggles (`port_alignment`, `split_pixels`). Each builder returns the
 * commands of ONE undoable envelope plus the optimistic prediction for the
 * pending overlay (07 §4.5): drags show the run ghosted at its target until
 * the patch confirms.
 *
 * Owner: patch agent.
 */

import { type Command } from '@/net';

import { type EntityId } from '../json';
import { type RunRef } from '../stage/commands';
import { type PortRun, type StartAddress } from '../stage/doc';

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

/** A prop's strings, or one string, dropped onto a port strip (`PatchRun` per string). */
export function patchProp(_prop: EntityId, _strings: readonly number[], _to: DropTarget): PatchEdit {
  throw new Error('owner: patch agent');
}

export function patchRun(_run: PortRun, _to: DropTarget): PatchEdit {
  throw new Error('owner: patch agent');
}

export function moveRun(_from: RunRef, _to: RunRef): PatchEdit {
  throw new Error('owner: patch agent');
}

export function unpatchRun(_run: RunRef): PatchEdit {
  throw new Error('owner: patch agent');
}

export function setStartAddress(_run: RunRef, _start: StartAddress): PatchEdit {
  throw new Error('owner: patch agent');
}

/** "Each port starts a new universe" toolbar toggle (`UniverseLayout.port_alignment`). */
export function setPortAlignment(_controller: EntityId, _newUniverse: boolean): PatchEdit {
  throw new Error('owner: patch agent');
}

/** "Split pixels across universes" toolbar toggle (`UniverseLayout.split_pixels`). */
export function setSplitPixels(_controller: EntityId, _split: boolean): PatchEdit {
  throw new Error('owner: patch agent');
}

/** Port inspector field write (`/stage/controllers/{c}/ports/{i}/…`, ERRATA E3). */
export function setPortField(_controller: EntityId, _port: number, _field: string, _value: unknown): PatchEdit {
  throw new Error('owner: patch agent');
}
