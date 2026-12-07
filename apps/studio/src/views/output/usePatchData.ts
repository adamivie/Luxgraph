/**
 * Patch data hook (09 §C): `patch.summary {detail: true}` refreshed on
 * `doc.patch` touching `stage.controllers` / `stage.props` and on `devices`
 * changes (debounced 100 ms), `patch.guardrails`, and the live `devices`
 * topic; derives `ControllerPatchModel`s with `controllerPatchModels`.
 *
 * Owner: patch agent.
 */

import { type DeviceHealthInfo, type PatchGuardrailsResult, type PatchSummaryResult } from '@/gen/proto';
import { type ControllerPatchModel } from '@/model';

export interface PatchData {
  readonly status: 'loading' | 'ready' | 'unavailable';
  readonly summary: PatchSummaryResult | null;
  readonly guardrails: PatchGuardrailsResult | null;
  readonly devices: readonly DeviceHealthInfo[];
  readonly controllers: readonly ControllerPatchModel[];
}

export function usePatchData(): PatchData {
  throw new Error('owner: patch agent');
}
