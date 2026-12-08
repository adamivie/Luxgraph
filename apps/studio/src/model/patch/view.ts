/**
 * Read models of the Output/Patch mode (07 §11, 09 C.4): port strips with
 * proportional run segments and derived address ranges, the universe map
 * rows, the address readout text, installer-sheet rows and the colour-order
 * wizard state machine. Pure: inputs are the validated `StageDoc`, the R18
 * results (`patch.summary {detail}`, `patch.lookup`, `patch.find`) and the
 * `devices` topic; outputs are plain data the views draw.
 *
 * Owner: patch agent.
 */

import {
  type ControllerSummaryInfo,
  type DeviceHealthInfo,
  type PatchFindResult,
  type PixelAddrInfo,
} from '@/gen/proto';

import { type RunStatus, type RunSummaryInfo, type SeenColor, type UniverseSpanInfo } from '@/gen/proto';
import { type EntityId } from '../json';
import { type Controller, type Port, type StageDoc, type StartAddress } from '../stage/doc';

/** One segment of a port strip (07 §11.3). */
export type StripSegment =
  | {
      readonly kind: 'run';
      readonly run: number;
      readonly prop: EntityId;
      readonly propName: string;
      readonly string: number;
      readonly nodes: number;
      readonly start: StartAddress;
      /** Derived address range, from `patch.summary {detail}` (`null` until loaded). */
      readonly range: RunSummaryInfo | null;
      readonly status: RunStatus;
      /** S0801 duplicate patched as a deliberate copy. */
      readonly mirror: boolean;
    }
  | { readonly kind: 'gap'; readonly run: number; readonly nodes: number }
  | { readonly kind: 'null'; readonly nodes: number; readonly at: 'start' | 'end' };

export interface PortStripModel {
  readonly controller: EntityId;
  readonly port: number;
  readonly label: string;
  readonly segments: readonly StripSegment[];
  readonly totalNodes: number;
  /** `Port.max_pixels` (controller DB); `null` = unknown. */
  readonly capacity: number | null;
  /** Nodes beyond capacity (S0803, rendered red). */
  readonly overflow: number;
  /** ≥ 90 % of capacity (S0809 advance warning). */
  readonly nearCapacity: boolean;
}

export interface ControllerPatchModel {
  readonly controller: Controller;
  readonly health: DeviceHealthInfo | null;
  readonly strips: readonly PortStripModel[];
  readonly summary: ControllerSummaryInfo | null;
}

/** One row of the universe map (07 §11.4). */
export interface UniverseRow {
  readonly controller: EntityId;
  readonly universe: number;
  readonly used: number;
  readonly spans: readonly UniverseSpanInfo[];
  readonly conflicts: number;
}

/** One row of the installer sheet (09 C.4): what the person on the ladder needs. */
export interface InstallerRow {
  readonly port: number;
  readonly run: number;
  readonly prop: string;
  readonly string: number | null;
  readonly pixels: number;
  readonly startAddress: string;
  readonly endAddress: string;
  readonly ic: string;
  readonly colorOrder: string;
  readonly nullPixels: string;
  readonly notes: string;
}

export function controllerPatchModels(
  _doc: StageDoc,
  _summary: readonly ControllerSummaryInfo[],
  _health: ReadonlyMap<string, DeviceHealthInfo>,
): readonly ControllerPatchModel[] {
  throw new Error('owner: patch agent');
}

export function portStrip(
  _doc: StageDoc,
  _controller: Controller,
  _port: Port,
  _summary: ControllerSummaryInfo | null,
): PortStripModel {
  throw new Error('owner: patch agent');
}

export function universeRows(_summary: ControllerSummaryInfo): readonly UniverseRow[] {
  throw new Error('owner: patch agent');
}

/**
 * The click-to-address readout (09 C.4), e.g. "Garage matrix · pixel 137 of 512 ·
 * column 9, row 5 → Falcon F16 · port 3 · U3 ch 409–411 · wire order G R B".
 * Port-native outputs read "port 3 · byte 1,230".
 */
export function addressReadout(
  _addr: PixelAddrInfo,
  _context: { readonly propPixels: number; readonly nativeXy: readonly [number, number] | null },
): string {
  throw new Error('owner: patch agent');
}

/** Find-address result text ("pixel 137 of Garage matrix · component G" or "unused"). */
export function findReadout(_result: PatchFindResult, _doc: StageDoc): string {
  throw new Error('owner: patch agent');
}

export function installerRows(
  _doc: StageDoc,
  _controller: EntityId,
  _summary: ControllerSummaryInfo,
): readonly InstallerRow[] {
  throw new Error('owner: patch agent');
}

/** RFC 4180 CSV of an installer sheet (CRLF line ends, quoted fields). */
export function installerCsv(_rows: readonly InstallerRow[]): string {
  throw new Error('owner: patch agent');
}

/** Colour-order wizard (09 C.4): light byte k, ask, next; apply only on a permutation. */
export type ColorOrderWizardState =
  | { readonly step: 'idle' }
  | { readonly step: 'asking'; readonly byte: number; readonly bytes: number; readonly answers: readonly SeenColor[] }
  | { readonly step: 'invalid'; readonly answers: readonly SeenColor[]; readonly reason: string }
  | { readonly step: 'ready'; readonly answers: readonly SeenColor[]; readonly order: string }
  | { readonly step: 'applied'; readonly order: string };

export type ColorOrderWizardEvent =
  | { readonly t: 'start'; readonly bytes: 3 | 4 }
  | { readonly t: 'answer'; readonly seen: SeenColor }
  | { readonly t: 'applied' }
  | { readonly t: 'restart' }
  | { readonly t: 'cancel' };

export function colorOrderWizard(_state: ColorOrderWizardState, _event: ColorOrderWizardEvent): ColorOrderWizardState {
  throw new Error('owner: patch agent');
}
