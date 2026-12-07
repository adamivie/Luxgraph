/**
 * `StageCommand` (03 §16.1, M1e set; `lux-commands::command::StageCommand`,
 * internally tagged by `op`, snake_case) and builders that wrap a command in
 * the generic `Command` envelope item (`{kind: "stage", args}`).
 *
 * The generated `Command` type carries stage args as `unknown`; this module is
 * the typed mirror. Every builder output is checked against Rust by the
 * fixture round-trip (docs/dev/M1c-frontend.md §6.2).
 *
 * Owner: stage agent (all variants except `set_start_address` / `move_run` /
 * `set_ports` / `patch_run` / `unpatch_run`: patch agent).
 */

import { type Command } from '@/net';

import { type EntityId, type Json, type Vec3 } from '../json';
import {
  type Assembly,
  type Canvas,
  type Controller,
  type EmitterId,
  type Group,
  type GroupMember,
  type NamedSelection,
  type NodeRangeSet,
  type Port,
  type PortRun,
  type Prop,
  type PropModel,
  type Scenery,
  type StartAddress,
  type SubProp,
  type Transform3,
  type View,
} from './doc';

export type TransformTarget =
  | { readonly kind: 'prop'; readonly id: EntityId }
  | { readonly kind: 'assembly'; readonly id: EntityId }
  | { readonly kind: 'scenery'; readonly id: EntityId };
export type TaggableId =
  | { readonly kind: 'prop'; readonly id: EntityId }
  | { readonly kind: 'controller'; readonly id: EntityId }
  | { readonly kind: 'group'; readonly id: EntityId };
export type MirrorPlane = 'yz' | 'xz' | 'xy';
export type AlignMode =
  | 'left'
  | 'right'
  | 'top'
  | 'bottom'
  | 'front'
  | 'back'
  | 'center_x'
  | 'center_y'
  | 'center_z'
  | 'distribute_x'
  | 'distribute_y'
  | 'distribute_z';
export type ImportFormat = 'xlights_xmodel' | 'xlights_rgb_effects' | 'xlights_networks' | 'points';

export interface RunRef {
  readonly controller: EntityId;
  /** Physical port number (`Port.index`). */
  readonly port: number;
  /** Position in the port's `runs`. */
  readonly index: number;
}

/**
 * Entity JSON for `Add*`: the required fields `R`, everything else optional (the
 * engine fills serde defaults; a missing `id` is generated server-side, but the
 * Studio supplies ids so it can predict, 01 §6.1 rule 3).
 */
export type NewEntity<T, R extends keyof T> = Pick<T, R> & Partial<Omit<T, R>>;

export type StageCommand =
  | { readonly op: 'add_prop'; readonly prop: NewEntity<Prop, 'name' | 'model'>; readonly index?: number }
  | { readonly op: 'remove_prop'; readonly prop: EntityId }
  | { readonly op: 'set_model'; readonly prop: EntityId; readonly model: PropModel }
  | { readonly op: 'set_transform'; readonly props: readonly EntityId[]; readonly transforms: readonly Transform3[] }
  | {
      readonly op: 'add_controller';
      readonly controller: NewEntity<Controller, 'name' | 'transport' | 'output'>;
      readonly index?: number;
    }
  | { readonly op: 'remove_controller'; readonly controller: EntityId }
  | { readonly op: 'set_ports'; readonly controller: EntityId; readonly ports: readonly Port[] }
  | {
      readonly op: 'patch_run';
      readonly controller: EntityId;
      readonly port: number;
      readonly index: number;
      readonly run: PortRun;
    }
  | { readonly op: 'unpatch_run'; readonly controller: EntityId; readonly port: number; readonly index: number }
  | { readonly op: 'nudge_transform'; readonly props: readonly EntityId[]; readonly delta: Vec3 }
  | { readonly op: 'set_pixel_positions'; readonly prop: EntityId; readonly positions: readonly (Vec3 | null)[] }
  | { readonly op: 'set_hidden_nodes'; readonly prop: EntityId; readonly hidden: NodeRangeSet }
  | { readonly op: 'reorder_emitters'; readonly order: readonly EmitterId[] }
  | {
      readonly op: 'duplicate_emitters';
      readonly props: readonly EntityId[];
      readonly offset: Vec3;
      readonly ids?: readonly EntityId[];
    }
  | { readonly op: 'mirror'; readonly props: readonly EntityId[]; readonly plane: MirrorPlane }
  | { readonly op: 'align'; readonly props: readonly EntityId[]; readonly mode: AlignMode }
  | { readonly op: 'convert_to_point_cloud'; readonly prop: EntityId }
  | { readonly op: 'add_assembly'; readonly assembly: NewEntity<Assembly, 'name'> }
  | { readonly op: 'remove_assembly'; readonly assembly: EntityId }
  | {
      readonly op: 'set_parent';
      readonly target: TransformTarget;
      readonly parent: EntityId | null;
      readonly keep_world: boolean;
    }
  | { readonly op: 'add_group'; readonly group: NewEntity<Group, 'name'> }
  | { readonly op: 'remove_group'; readonly group: EntityId }
  | { readonly op: 'set_group_members'; readonly group: EntityId; readonly members: readonly GroupMember[] }
  | { readonly op: 'add_sub_prop'; readonly subprop: NewEntity<SubProp, 'prop' | 'name' | 'nodes'> }
  | { readonly op: 'remove_sub_prop'; readonly subprop: EntityId }
  | { readonly op: 'set_tags'; readonly target: TaggableId; readonly tags: readonly string[] }
  | { readonly op: 'save_selection'; readonly selection: NewEntity<NamedSelection, 'name' | 'expr'> }
  | { readonly op: 'remove_selection'; readonly selection: EntityId }
  | { readonly op: 'add_canvas'; readonly canvas: NewEntity<Canvas, 'name' | 'members'>; readonly index?: number }
  | { readonly op: 'remove_canvas'; readonly canvas: EntityId }
  | { readonly op: 'fit_canvas_to_members'; readonly canvas: EntityId }
  | { readonly op: 'add_scenery'; readonly scenery: NewEntity<Scenery, 'name' | 'kind'> }
  | { readonly op: 'remove_scenery'; readonly scenery: EntityId }
  | { readonly op: 'add_view'; readonly view: NewEntity<View, 'name' | 'camera'> }
  | { readonly op: 'remove_view'; readonly view: EntityId }
  | { readonly op: 'import'; readonly format: ImportFormat; readonly data: string }
  | { readonly op: 'set_start_address'; readonly run: RunRef; readonly start: StartAddress }
  | { readonly op: 'move_run'; readonly from: RunRef; readonly to: RunRef };

export type StageOp = StageCommand['op'];

/** Wraps a stage command as a `cmd.apply` command item. */
export function stageCommand(cmd: StageCommand): Command {
  return { kind: 'stage', args: cmd };
}

/** A generic `Set` (`{kind: "set", args: {path, value}}`) on a stage document path. */
export function stageSet(path: string, value: Json): Command {
  if (!path.startsWith('/stage/')) throw new RangeError(`stageSet: ${path} is not a stage document path`);
  return { kind: 'set', args: { path, value } };
}
