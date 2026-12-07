/**
 * `@/model` — typed read models of the engine Document and command builders
 * for the M1c editors (docs/dev/M1c-frontend.md §2): stage (03), patch (09 C),
 * mixer (05). Pure functions over the untrusted mirror JSON; no React, no
 * store, no styling, so every function is unit-testable in isolation.
 * May depend on `@/net` (protocol types) and the generated `@/gen/*`.
 * Owners: stage agent (`stage/`), patch agent (`patch/`), design agent
 * (`mixer/`), backend agent (`api.ts`).
 */
export { type EntityId, type Json, type Quat, type Vec2, type Vec3 } from './json';

// Stage (03).
export * from './stage/doc';
export {
  type AlignMode,
  type ImportFormat,
  type MirrorPlane,
  type NewEntity,
  type RunRef,
  type StageCommand,
  stageCommand,
  type StageOp,
  stageSet,
  type TaggableId,
  type TransformTarget,
} from './stage/commands';
export { classifyStagePath, type StageEditClass, stagePaths } from './stage/paths';
export {
  effectiveEmitterOrder,
  emitterOrderIndex,
  orderedCanvases,
  propsTree,
  type PropsTreeNode,
  type PropSummary,
  type ReadIssue,
  readStage,
  type StageRead,
  summarizeProp,
  readEmitterId,
  tagIndex,
} from './stage/read';
export {
  defaultModel,
  MODEL_FIELDS,
  MODEL_GLYPHS,
  MODEL_LABELS,
  type ModelField,
  type ModelFieldKind,
  modelExtent,
  modelFields,
  modelNodeCount,
  modelStrings,
} from './stage/models';
export {
  explicitProps,
  formatF32,
  isDynamicSelection,
  parseSelectionExpr,
  propsExpr,
  renderSelection,
  type SelectionExpr,
  selectionJson,
} from './stage/selection';

// Patch (09 C, 07 §11).
export {
  moveRun,
  patchProp,
  patchRun,
  type DropTarget,
  type PatchEdit,
  setPortAlignment,
  setPortField,
  setSplitPixels,
  setStartAddress,
  unpatchRun,
} from './patch/commands';
export {
  addressReadout,
  colorOrderWizard,
  type ColorOrderWizardEvent,
  type ColorOrderWizardState,
  type ControllerPatchModel,
  controllerPatchModels,
  findReadout,
  installerCsv,
  type InstallerRow,
  installerRows,
  portStrip,
  type PortStripModel,
  type StripSegment,
  type UniverseRow,
  universeRows,
} from './patch/view';

// Mixer (05, Perform basic).
export {
  type BusDoc,
  type ChannelStripDoc,
  type ClipSlotDoc,
  type InsertDoc,
  type MasterDoc,
  type MixerCommand,
  mixerCommand,
  type MixerView,
  readMixer,
  type SendDoc,
  type TrackDoc,
} from './mixer/doc';

// Engine API additions pending generation (M1c-frontend §5; see the migration rule in api.ts).
export * from './api';
