/**
 * `@/views` — the M1c mode views and inspectors (docs/dev/M1c-frontend.md
 * §3): Stage (stage agent), Output (patch agent), Perform and Show (design
 * agent). Contributed to the shell through `WORKBENCH` by `@/routes`; the
 * shell never imports this module. A mode without an entry here (Graph,
 * until the M1c-B node editor) keeps the shell's built-in view.
 */
import { type ComponentType } from 'react';

import { type ShellContributions } from '@/shell';

import { OutputMode } from './output/OutputMode';
import { PerformMode } from './perform/PerformMode';
import { ShowMode } from './show/ShowMode';
import { PortInspector } from './output/PortInspector';
import { CanvasInspector } from './stage/CanvasInspector';
import { OrgInspector } from './stage/OrgInspector';
import { PropInspector } from './stage/PropInspector';
import { StageMode } from './stage/StageMode';
import { NodeInspector as NodeInspectorView } from './graph/inspector/NodeInspector';
import { GraphMode as GraphModeView } from './graph/GraphMode';

export const WORKBENCH: ShellContributions = {
  modes: { stage: StageMode, content: GraphModeView, output: OutputMode, perform: PerformMode, show: ShowMode },
  inspectors: [
    // Stage (stage agent).
    { kinds: ['prop'], component: PropInspector },
    { kinds: ['assembly', 'group', 'subprop', 'scenery', 'view', 'selection'], component: OrgInspector },
    { kinds: ['canvas'], component: CanvasInspector },
    // Output (patch agent).
    { kinds: ['port'], component: PortInspector },
    // Node editor (M1c-B2 panels agent).
    { kinds: ['node'], component: NodeInspectorView },
  ],
};

// Stage (stage agent).
export { BookmarksMenu, type BookmarksMenuProps } from './stage/BookmarksMenu';
export { CanvasesPanel, CanvasInspector, type CanvasInspectorProps, useCanvasInfo } from './stage/CanvasInspector';
export { CanvasView, type CanvasViewProps } from './stage/CanvasView';
export { ImportDialog, type ImportDialogProps } from './stage/ImportDialog';
export { OrgInspector, type OrgInspectorProps } from './stage/OrgInspector';
export { PreviewPip, type PreviewPipProps } from './stage/PreviewPip';
export { PropInspector, type PropInspectorProps } from './stage/PropInspector';
export { PropsList } from './stage/PropsList';
export { SelectionBuilder, type SelectionBuilderProps } from './stage/SelectionBuilder';
export { StageMode } from './stage/StageMode';
export { StageToolbar, type StageToolbarProps } from './stage/StageToolbar';
export { StageViewport, type StageViewportProps } from './stage/StageViewport';
export { WiringOverlay, type WiringOverlayProps } from './stage/WiringOverlay';
export { createStageActions } from './stage/stageActions';
export {
  createStageStore,
  type GizmoSpace,
  type StageSelection,
  type StageSelItem,
  type StageUi,
  type StageUiActions,
  type StageUiState,
  type StageUiStore,
} from './stage/stageStore';
export { type DrawEvent, type DrawResult, type DrawState, STAGE_TOOLS, type StageTool, stepDraw } from './stage/tools';
export { GizmoDrag } from './stage/gizmo';
export { predictEmitters, worldMatrix } from './stage/prediction';
export { type PixelPreviewState, usePixelPreview } from './stage/usePixelPreview';
export { type ViewportHostState, useViewportHost } from './stage/useViewportHost';
export { stageStoreFor, useStageStoreApi, useStageUi, viewportBusFor, ViewportBus } from './stage/stageContext';
export { emitStageEvent, onStageEvent, type StageEvent } from './stage/stageActions';

// Output (patch agent).
export { ActiveTestsChip } from './output/ActiveTestsChip';
export { AddressReadout, type AddressReadoutProps } from './output/AddressReadout';
export { ColorOrderWizard, type ColorOrderWizardProps } from './output/ColorOrderWizard';
export { DevicesPanel } from './output/DevicesPanel';
export { FindAddress, type FindAddressProps } from './output/FindAddress';
export { GuardrailsPanel } from './output/GuardrailsPanel';
export { InstallerSheet, type InstallerSheetProps } from './output/InstallerSheet';
export { OutputMode } from './output/OutputMode';
export { PortInspector, type PortInspectorProps } from './output/PortInspector';
export { PortStrips, type PortStripsProps } from './output/PortStrips';
export { TestPatternMenu, type TestPatternMenuProps } from './output/TestPatternMenu';
export { UniverseMap, type UniverseMapProps } from './output/UniverseMap';
export { WalkPixels, type WalkPixelsProps } from './output/WalkPixels';
export { WiringPicture, type WiringPictureProps } from './output/WiringPicture';
export { createOutputActions } from './output/outputActions';
export {
  createOutputStore,
  type OutputUi,
  type OutputUiActions,
  type OutputUiState,
  type OutputUiStore,
  type TestTarget,
} from './output/outputStore';
export { type PatchData, patchDataFor, usePatchData } from './output/usePatchData';
export { outputStoreFor, useOutputUi } from './output/outputContext';
export { RUN_MIME, STRING_MIME } from './output/PortStrips';
export { stopAllTests } from './output/tests';

// Perform (design agent).
export { BusStrip, type BusStripProps } from './perform/BusStrip';
export { ChannelStrip, type ChannelStripProps } from './perform/ChannelStrip';
export { ClipGrid, type ClipGridProps } from './perform/ClipGrid';
export { InsertRack, type InsertRackProps } from './perform/InsertRack';
export { MasterStrip } from './perform/MasterStrip';
export { PerformMode } from './perform/PerformMode';
export { SendKnobs, type SendKnobsProps } from './perform/SendKnobs';
export { createPerformActions } from './perform/performActions';
export { type ClipStateApi, useClipState } from './perform/useClipState';
export { type MetersState, useMeters } from './perform/useMeters';

// Show (design agent).
export { ShowMode } from './show/ShowMode';
export { type ShowLockApi, useShowLock } from './show/useShowLock';

// Content: node editor (M1c part B, docs/dev/M1c-B2-node-editor.md). Not in WORKBENCH until it
// renders for real (§3.2 rule): canvas agent registers `modes.content`, panels agent the
// `{kinds: ['node'], component: NodeInspector}` inspector.
export { GraphMode } from './graph/GraphMode';
export { NodeInspector } from './graph/inspector/NodeInspector';
export { type ParamPanelContribution, type ParamPanelProps, PARAM_PANELS } from './graph/inspector/paramPanels';
export {
  createGraphEditorStore,
  type FocusedInstance,
  type GraphEditor,
  type GraphEditorStore,
  type GraphSelection,
  type Interaction,
  type Viewport,
} from './graph/graphEditorStore';
export { graphStoreFor, useGraphEditor } from './graph/graphContext';
export {
  graphOfClipSlot,
  graphOfInsert,
  graphOfTrack,
  type GraphOpenRequest,
  useOpenGraph,
} from './graph/panels/graphNavigation';

/** The `/__perf/stage` renderer harness, code-split (loaded only by its route). */
export const loadPerfStage = (): Promise<{ default: ComponentType }> => import('./stage/PerfStage');
/** `/__perf/graph` node editor perf harness (canvas agent), code-split like the stage one. */
export const loadPerfGraph = (): Promise<{ default: ComponentType }> => import('./graph/PerfGraph');
