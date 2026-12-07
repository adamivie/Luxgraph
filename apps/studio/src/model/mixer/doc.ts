/**
 * Read model of the mixer for Perform (basic, 07 §13, 05 M1): tracks with
 * inserts, sends, scope and clip slots; buses; groups (track kind `Group`);
 * the master. Canonical JSON of `lux-model::doc::mixer` (serde exact).
 *
 * The M1b strip reader (`shell/engine/docModel.ts`) stays the source for the
 * five strip fields the shell's inspector shows; this module covers the rest
 * and is what the Perform views use.
 *
 * Owner: design agent (Perform/Show views).
 */

import { type Command } from '@/net';

import { type EntityId, type Json } from '../json';

export type BlendModeName = string;
export type FaderTarget = 'Opacity' | 'Intensity';

export interface ChannelStripDoc {
  readonly opacity: number;
  readonly intensity: number;
  readonly blend: BlendModeName;
  readonly mute: boolean;
  readonly solo: boolean;
  readonly solo_safe: boolean;
  readonly fader_target: FaderTarget;
  readonly evaluate_when_muted: boolean;
}

export interface InsertDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly graph: EntityId;
  readonly bypass: boolean;
  readonly mix: number;
}

export interface SendDoc {
  readonly amount: number;
  readonly tap: 'Pre' | 'Post';
  readonly enabled: boolean;
}

export interface SlotClipDoc {
  readonly clip: EntityId;
  readonly graph: EntityId;
  readonly name: string;
}

export interface ClipSlotDoc {
  readonly clip: SlotClipDoc | null;
  readonly has_stop: boolean;
}

export interface TrackDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly color: readonly [number, number, number];
  /** `TrackKind` JSON (`"Clip"`, `{"Group": …}`, …; shape owned by 05). */
  readonly kind: Json;
  readonly mixer: ChannelStripDoc;
  readonly inserts: readonly InsertDoc[];
  readonly sends: Readonly<Record<EntityId, SendDoc>>;
  readonly scope: Json;
  readonly clip_slots: readonly ClipSlotDoc[];
}

export interface BusDoc {
  readonly id: EntityId;
  readonly name: string;
  readonly color: readonly [number, number, number];
  readonly inserts: readonly InsertDoc[];
  readonly mixer: ChannelStripDoc;
  readonly sends: Readonly<Record<EntityId, SendDoc>>;
}

export interface MasterDoc {
  readonly intensity: number;
  readonly inserts: readonly InsertDoc[];
  readonly bus_order: readonly EntityId[];
  readonly fade_to_black: { readonly time_s: number };
}

/** What Perform renders: strips in `track_order`, groups folded, buses, master. */
export interface MixerView {
  readonly tracks: readonly TrackDoc[];
  /** Group track id → child track ids (05 groups). */
  readonly groups: ReadonlyMap<EntityId, readonly EntityId[]>;
  readonly buses: readonly BusDoc[];
  readonly master: MasterDoc;
  /** Scene count = longest `clip_slots` (the grid is rectangular). */
  readonly scenes: number;
}

export function readMixer(_mixerJson: unknown): MixerView {
  throw new Error('owner: design agent');
}

/** `MixerCommand` items for Perform (05 M1 set, `lux-commands::MixerCommand`). */
export type MixerCommand =
  | { readonly op: 'add_bus'; readonly bus: Partial<BusDoc> & Pick<BusDoc, 'name'>; readonly index?: number }
  | { readonly op: 'remove_bus'; readonly bus: EntityId }
  | {
      readonly op: 'set_send';
      readonly owner: Json;
      readonly bus: EntityId;
      readonly send: SendDoc | null;
    }
  | {
      readonly op: 'add_insert';
      readonly owner: Json;
      readonly insert: Partial<InsertDoc> & Pick<InsertDoc, 'graph'>;
      readonly index?: number;
    }
  | { readonly op: 'remove_insert'; readonly owner: Json; readonly insert: EntityId }
  | { readonly op: 'group_tracks'; readonly tracks: readonly EntityId[]; readonly group: Json }
  | { readonly op: 'ungroup'; readonly group: EntityId };

export function mixerCommand(_cmd: MixerCommand): Command {
  throw new Error('owner: design agent');
}
