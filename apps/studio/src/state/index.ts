/**
 * `@/state` — client state (07 §4): the Zustand store and its slices, the
 * document mirror with RFC 6902 patches and the pending overlay, the LiveBus,
 * gestures, the transport model and the sync layer that connects them to the
 * EngineClient. May depend on `@/net` and `@/preview`; never on views or styling.
 * Owner: engine agent (docs/dev/M1b-frontend.md).
 */
export {
  browserDeviceName,
  knownBrowserDeviceName,
  createEngineConnection,
  defaultEngineUrl,
  type EngineConnection,
  type EngineConnectionOptions,
} from './connection';
export {
  type CanonicalDoc,
  type DocState,
  type EditError,
  getPath,
  type GhostSpec,
  ghostsOf,
  type PendingOp,
} from './doc';
export { type ConnSlice, type DiagSlice, type DocSlice, type HistorySlice, type StatusSlice } from './engineSlices';
export {
  browserRaf,
  createFrameScheduler,
  type FramePhase,
  type FrameScheduler,
  manualRaf,
  type RafLike,
} from './frameScheduler';
export { GestureController, type GestureState, LiveSender, newGestureId, type SessionMode } from './gestures';
export { useConnState, useDocValue, useSlotValue } from './hooks';
export { LiveBus, type LocalOverride, type TrackSession } from './liveBus';
export { applyPatch, parsePointer, PatchError, toPointer } from './patch';
export { createStudioStore, type StudioState, type StudioStore, studioStore, useStudio } from './store';
export { connectEngineSync, DEFAULT_TOPICS, type EditRequest, type EngineSync, type EngineSyncOptions } from './sync';
export { TransportModel } from './transport';
export { isWorkspaceMode, type UiSlice, WORKSPACE_MODES, type WorkspaceMode } from './ui';
