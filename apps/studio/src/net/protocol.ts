/**
 * Wire types of the control protocol (01 §10, §21) used by the Studio.
 *
 * The types are the ones generated from the Rust source of truth
 * (`lux-api::proto`, specta → `src/gen/proto.ts`, 01 §10.2): this module
 * re-exports them, adds the handful of scalar aliases the client uses, and
 * provides the runtime guards. Every message received from the engine is
 * `unknown` until a guard below has narrowed it; the guards check every
 * required field of the generated type (and the type of every optional field
 * that is present), so a narrowed value really has the generated shape.
 *
 * Nothing here is hand-written protocol: when `lux-api` changes, regenerate
 * `src/gen/proto.ts` and `tsc` points at every place that must follow.
 */

import {
  type ApplyResult,
  type ClientErrorMsg,
  type ClientKind,
  type CtlSlotsMsg,
  type DiagMsg,
  type Diagnostic,
  type DocGetResult,
  type DocPatch,
  type DocResetMsg,
  type DocSnapshotResult,
  type EngineStatus,
  type GestureBeginResult,
  type GestureEndResult,
  type GesturePreemptedMsg,
  type Health,
  type HelloResult,
  type HistoryChangedMsg,
  type HistoryItem,
  type LiveStateMsg,
  type Origin,
  type PatchOp,
  type PatchOrigin,
  type PingResult,
  type PresenceEntry,
  type PresenceMsg,
  type ProtocolVersion,
  type SafeModeReason,
  type SaveReport,
  type Severity,
  type SlotInfo,
  type StageLayout,
  type StreamOpenResult,
  type SubRef,
  type TrackSessionMsg,
  type TransportSnap,
  type TxnRef,
  type UndoResult,
} from '@/gen/proto';

export type {
  ApplyResult,
  ClientErrorMsg,
  ClientInfo,
  ClientKind,
  Command,
  CommandEnvelope,
  CtlSlotsMsg,
  DiagMsg,
  Diagnostic,
  DocGetParams,
  DocGetResult,
  DocPatch,
  DocResetMsg,
  DocSnapshotParams,
  DocSnapshotResult,
  Duration,
  EngineStatus,
  GestureBegin,
  GestureBeginResult,
  GestureEnd,
  GestureEndResult,
  GesturePreemptedMsg,
  GroupRef,
  Health,
  HealthStatus,
  HelloAuth,
  HelloParams,
  HelloResult,
  HistoryChangedMsg,
  HistoryItem,
  HistoryJumpParams,
  HistoryListParams,
  Limits,
  LiveCaptureParams,
  LiveReleaseParams,
  LiveSetItem,
  LiveSetParams,
  LiveStateMsg,
  LuxError,
  OnOffParams,
  OpenOpts,
  Origin,
  PatchOp,
  PatchOrigin,
  PingParams,
  PingResult,
  PixelEncoding,
  PixelFormat,
  PixelsStreamParams,
  PixelTap,
  PresenceEntry,
  PresenceMsg,
  PresenceSetParams,
  ProjectNewParams,
  ProjectOpenParams,
  ProjectRecoverParams,
  ProjectSaveAsParams,
  ProjectSaveParams,
  ProtocolVersion,
  RecoveryChoice,
  ResumeOutcome,
  ResumeRequest,
  RpcErrorObject,
  SafeModeReason,
  SaveFormat,
  SaveOpts,
  SaveReport,
  ServerInfo,
  SessionMode,
  SessionSetParams,
  SetProperty,
  Severity,
  SlotInfo,
  StageLayout,
  StreamCloseParams,
  StreamKind,
  StreamOpenParams,
  StreamOpenResult,
  StreamUpdateParams,
  SubAddParams,
  SubFilter,
  SubRef,
  Topic,
  TrackSessionMsg,
  TransportSnap,
  TxnRef,
  UndoParams,
  UndoPolicy,
  UndoResult,
  UndoScope,
  ValuesStreamParams,
} from '@/gen/proto';

/** Protocol version this client speaks (`luxgraph.v1`, minor negotiated in `hello`). */
export const PROTOCOL: ProtocolVersion = { major: 1, minor: 1 };

/** `DocRev` (u64 on the wire, below 2⁵³ in practice: 01 §10.2, M1a-interfaces §7). */
export type DocRev = number;
/** `ClientId` (u32). */
export type ClientId = number;
/** RFC 6901 JSON Pointer into the canonical document (01 §5.2). */
export type DocPath = string;
/** A live-parameter path (01 §5.2). */
export type ParamPath = string;
/**
 * Client-chosen gesture id (`GestureBegin.gesture: u64`). Kept below 2⁵³ so it
 * survives JSON number round-trips exactly.
 */
export type GestureId = number;
/** Transaction id returned by `txn.begin` (`u64`). */
export type TxnId = number;

/** Features this client asks for (01 §10.2). */
export const CLIENT_FEATURES: readonly string[] = [
  'patches.v1',
  'binary.v1',
  'presence',
  'meters.v1',
  'clips.v1',
  // M1c-C1 (node editor): inline subgraph addressing, materialize, project node presets, telemetry.
  'graph.at.v1',
  'graph.materialize.v1',
  'node_presets.v1',
  'telemetry.frames.v1',
  // M1c-C1 (A2 deviation 12): the engine ends a stream whose target went away with `stream.closed`.
  'stream.closed.v1',
];

/** Every `ClientKind` serde name (`lux-api::wire::ClientKind`). */
export const CLIENT_KINDS = [
  'studio',
  'studio-web',
  'studio-show',
  'remote',
  'agent',
  'copilot',
  'osc',
  'script',
] as const satisfies readonly ClientKind[];

/** Every `Severity` name. */
export const SEVERITIES = ['Info', 'Warning', 'Error'] as const satisfies readonly Severity[];

// ---------------------------------------------------------------------------
// Primitive guards.

export function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function isNum(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

/** f64 fields are `number | null` in the generated types (serde writes NaN/∞ as `null`). */
function isNumOrNull(v: unknown): v is number | null {
  return v === null || isNum(v);
}

/** An integer id (u32/u64 below 2⁵³). */
function isUint(v: unknown): v is number {
  return isNum(v) && Number.isInteger(v) && v >= 0;
}

function isStr(v: unknown): v is string {
  return typeof v === 'string';
}

function isBool(v: unknown): v is boolean {
  return typeof v === 'boolean';
}

function isStrArray(v: unknown): v is string[] {
  return Array.isArray(v) && v.every(isStr);
}

function isUintArray(v: unknown): v is number[] {
  return Array.isArray(v) && v.every(isUint);
}

/** Optional field: absent, or present with the right type. */
function opt(o: Record<string, unknown>, key: string, guard: (v: unknown) => boolean): boolean {
  return !(key in o) || o[key] === undefined || guard(o[key]);
}

/** Optional-and-nullable field (`x?: T | null`). */
function optNull(o: Record<string, unknown>, key: string, guard: (v: unknown) => boolean): boolean {
  return opt(o, key, (v) => v === null || guard(v));
}

export function isClientKind(v: unknown): v is ClientKind {
  return isStr(v) && (CLIENT_KINDS as readonly string[]).includes(v);
}

export function isSeverity(v: unknown): v is Severity {
  return isStr(v) && (SEVERITIES as readonly string[]).includes(v);
}

// ---------------------------------------------------------------------------
// Session.

export function isProtocolVersion(v: unknown): v is ProtocolVersion {
  return isRecord(v) && isUint(v['major']) && isUint(v['minor']);
}

export function isHelloResult(v: unknown): v is HelloResult {
  if (!isRecord(v)) return false;
  const server = v['server'];
  const limits = v['limits'];
  return (
    isStr(v['session']) &&
    isUint(v['client_id']) &&
    isRecord(server) &&
    isStr(server['name']) &&
    isStr(server['version']) &&
    isStr(server['os']) &&
    optNull(server, 'build', isStr) &&
    isProtocolVersion(v['protocol']) &&
    isStr(v['role']) &&
    isStrArray(v['permissions']) &&
    isStrArray(v['features']) &&
    isUint(v['doc_rev']) &&
    isUint(v['show_epoch']) &&
    optNull(v, 'resume', (r) => r === 'ok' || r === 'resync_required') &&
    isRecord(limits) &&
    isUint(limits['max_text']) &&
    isUint(limits['max_subs']) &&
    isUint(limits['max_streams']) &&
    isRecord(limits['rate']) &&
    isUint(limits['rate']['cmd_per_s']) &&
    isUint(limits['rate']['live_per_s'])
  );
}

export function isPingResult(v: unknown): v is PingResult {
  return isRecord(v) && isNumOrNull(v['t']) && isUint(v['server_ns']);
}

export function isSubRef(v: unknown): v is SubRef {
  return isRecord(v) && isUint(v['sub']);
}

export function isStreamOpenResult(v: unknown): v is StreamOpenResult {
  return isRecord(v) && isUint(v['stream_id']);
}

// ---------------------------------------------------------------------------
// Document.

export function isPatchOp(v: unknown): v is PatchOp {
  if (!isRecord(v) || !isStr(v['path'])) return false;
  switch (v['op']) {
    case 'add':
    case 'replace':
    case 'test':
      return 'value' in v;
    case 'remove':
      return true;
    case 'move':
    case 'copy':
      return isStr(v['from']);
    default:
      return false;
  }
}

export function isPatchOrigin(v: unknown): v is PatchOrigin {
  return (
    isRecord(v) &&
    isUint(v['client']) &&
    isClientKind(v['kind']) &&
    optNull(v, 'label', isStr) &&
    optNull(v, 'seq', isUint)
  );
}

export function isDocPatch(v: unknown): v is DocPatch {
  return (
    isRecord(v) &&
    isUint(v['rev']) &&
    isUint(v['base_rev']) &&
    isPatchOrigin(v['origin']) &&
    Array.isArray(v['ops']) &&
    v['ops'].every(isPatchOp) &&
    opt(v, 'filtered', isBool)
  );
}

export function isDocResetMsg(v: unknown): v is DocResetMsg {
  return isRecord(v) && isUint(v['rev']) && isStr(v['reason']);
}

export function isDocSnapshotResult(v: unknown): v is DocSnapshotResult {
  return isRecord(v) && isUint(v['rev']) && 'doc' in v;
}

export function isDocGetResult(v: unknown): v is DocGetResult {
  return isRecord(v) && isUint(v['rev']) && 'value' in v;
}

export function isDiagnostic(v: unknown): v is Diagnostic {
  return (
    isRecord(v) &&
    isSeverity(v['severity']) &&
    isStr(v['code']) &&
    isStr(v['message']) &&
    optNull(v, 'target', isStr) &&
    opt(v, 'related', isStrArray) &&
    opt(v, 'epoch', isUint)
  );
}

export function isApplyResult(v: unknown): v is ApplyResult {
  return (
    isRecord(v) &&
    isUint(v['rev']) &&
    opt(v, 'created', isStrArray) &&
    optNull(v, 'undo_entry', isUint) &&
    opt(v, 'diagnostics', (d) => Array.isArray(d) && d.every(isDiagnostic))
  );
}

export function isUndoResult(v: unknown): v is UndoResult {
  return isRecord(v) && isUint(v['rev']) && optNull(v, 'entry', isUint);
}

export function isTxnRef(v: unknown): v is TxnRef {
  return isRecord(v) && isUint(v['txn']);
}

export function isOrigin(v: unknown): v is Origin {
  return (
    isRecord(v) &&
    isUint(v['client']) &&
    isClientKind(v['kind']) &&
    optNull(v, 'user', isStr) &&
    optNull(v, 'session', isStr)
  );
}

export function isHistoryItem(v: unknown): v is HistoryItem {
  return (
    isRecord(v) &&
    isUint(v['id']) &&
    isStr(v['label']) &&
    isOrigin(v['origin']) &&
    isUint(v['at_ms']) &&
    isBool(v['redo'])
  );
}

/** `history.list` result (`Vec<HistoryItem>`). */
export function isHistoryList(v: unknown): v is HistoryItem[] {
  return Array.isArray(v) && v.every(isHistoryItem);
}

export function isHistoryChangedMsg(v: unknown): v is HistoryChangedMsg {
  return (
    isRecord(v) &&
    isBool(v['can_undo']) &&
    isBool(v['can_redo']) &&
    optNull(v, 'top_label', isStr) &&
    optNull(v, 'top_origin', isOrigin)
  );
}

// ---------------------------------------------------------------------------
// Live / show.

export function isSlotInfo(v: unknown): v is SlotInfo {
  return isRecord(v) && isUint(v['slot']) && isStr(v['path']) && isUint(v['len']);
}

export function isCtlSlotsMsg(v: unknown): v is CtlSlotsMsg {
  return isRecord(v) && isUint(v['epoch']) && Array.isArray(v['slots']) && v['slots'].every(isSlotInfo);
}

export function isTransportSnap(v: unknown): v is TransportSnap {
  return isRecord(v) && isBool(v['playing']) && isNumOrNull(v['bpm']) && isNumOrNull(v['beat']) && isUint(v['at_ns']);
}

/** One track of the `live.state` session grid (01 §10.6; slots 0-based). */
export function isTrackSessionMsg(v: unknown): v is TrackSessionMsg {
  return (
    isRecord(v) &&
    isStr(v['track']) &&
    optNull(v, 'playing', isUint) &&
    optNull(v, 'queued', isUint) &&
    opt(v, 'stopping', isBool) &&
    optNull(v, 'queued_at_beat', isNum)
  );
}

export function isLiveStateMsg(v: unknown): v is LiveStateMsg {
  return (
    isRecord(v) &&
    isUint(v['epoch']) &&
    isTransportSnap(v['transport']) &&
    isUintArray(v['live_slots']) &&
    opt(v, 'session', (s) => Array.isArray(s) && s.every(isTrackSessionMsg))
  );
}

export function isStageLayout(v: unknown): v is StageLayout {
  return (
    isRecord(v) &&
    isUint(v['epoch']) &&
    isUint(v['topo_version']) &&
    isUint(v['geom_version']) &&
    isUint(v['len']) &&
    isUint(v['emitter_count'])
  );
}

export function isGesturePreemptedMsg(v: unknown): v is GesturePreemptedMsg {
  return isRecord(v) && isUint(v['gesture']) && isStr(v['path']) && isUint(v['by']) && opt(v, 'by_name', isStr);
}

export function isGestureBeginResult(v: unknown): v is GestureBeginResult {
  return isRecord(v) && Array.isArray(v['owned']) && v['owned'].every(isBool) && isUintArray(v['preempted']);
}

export function isGestureEndResult(v: unknown): v is GestureEndResult {
  return isRecord(v) && optNull(v, 'undo_entry', isUint);
}

export function isDiagMsg(v: unknown): v is DiagMsg {
  return (
    isRecord(v) &&
    isUint(v['epoch']) &&
    isUint(v['rev']) &&
    Array.isArray(v['diagnostics']) &&
    v['diagnostics'].every(isDiagnostic)
  );
}

function isSafeModeReason(v: unknown): v is SafeModeReason {
  if (!isRecord(v)) return false;
  switch (v['kind']) {
    case 'crash_loop':
      return optNull(v, 'signature', isStr);
    case 'requested':
    case 'render_unstable':
      return true;
    default:
      return false;
  }
}

/** `engine.status` / `sys.status` (01 §10.4, `lux-api::proto::EngineStatus`). */
export function isEngineStatus(v: unknown): v is EngineStatus {
  return (
    isRecord(v) &&
    isStr(v['version']) &&
    optNull(v, 'project', isStr) &&
    isUint(v['doc_rev']) &&
    isUint(v['epoch']) &&
    isBool(v['dirty']) &&
    isBool(v['armed']) &&
    isBool(v['blackout']) &&
    optNull(v, 'safe_mode', isSafeModeReason) &&
    isBool(v['render_stalled']) &&
    isBool(v['compiling']) &&
    isNumOrNull(v['render_hz'])
  );
}

export function isClientErrorMsg(v: unknown): v is ClientErrorMsg {
  return isRecord(v) && isStr(v['method']) && optNull(v, 'path', isStr) && 'error' in v;
}

export function isHealth(v: unknown): v is Health {
  return (
    isRecord(v) &&
    (v['status'] === 'ok' || v['status'] === 'degraded' || v['status'] === 'safe_mode') &&
    isUint(v['uptime_s'])
  );
}

// ---------------------------------------------------------------------------
// Project.

function isDuration(v: unknown): boolean {
  return isRecord(v) && isUint(v['secs']) && isUint(v['nanos']);
}

/** `project.save` / `project.save_as` result and the `project.saved` payload. */
export function isSaveReport(v: unknown): v is SaveReport {
  return (
    isRecord(v) &&
    isStr(v['save_id']) &&
    isUint(v['rev']) &&
    isUint(v['files_written']) &&
    isUint(v['files_deleted']) &&
    isUint(v['bytes']) &&
    isDuration(v['duration'])
  );
}

// ---------------------------------------------------------------------------
// Engine replies that `lux-api` builds as ad-hoc JSON (`ControlResponse::Json`)
// and that therefore have no generated type yet. Mirrors of
// `lux-engine::backend` (`adopt`, `RecoveryLoaded`); reported to the engine
// owners so they move into `lux-api::proto` (then these become re-exports).

/** `project.open` / `project.new` result (`lux-engine::backend::adopt`). */
export interface ProjectOpened {
  /** The project path as the user named it. */
  readonly path: string;
  readonly name: string;
  readonly read_only: boolean;
  /** An unclean autosave exists: offer `project.recover`. */
  readonly recovery_available: boolean;
  readonly diagnostics: readonly Diagnostic[];
}

export function isProjectOpened(v: unknown): v is ProjectOpened {
  return (
    isRecord(v) &&
    isStr(v['path']) &&
    isStr(v['name']) &&
    isBool(v['read_only']) &&
    isBool(v['recovery_available']) &&
    Array.isArray(v['diagnostics']) &&
    v['diagnostics'].every(isDiagnostic)
  );
}

/** `project.recover {choice: "recover"}` result (journal replay report). */
export interface ProjectRecovered {
  /** Journal lines applied. */
  readonly applied: number;
  readonly diagnostics: readonly Diagnostic[];
}

export function isProjectRecovered(v: unknown): v is ProjectRecovered {
  return isRecord(v) && isUint(v['applied']) && Array.isArray(v['diagnostics']) && v['diagnostics'].every(isDiagnostic);
}

function isPresenceEntry(v: unknown): v is PresenceEntry {
  if (typeof v !== 'object' || v === null) return false;
  const e = v as Record<string, unknown>;
  return (
    typeof e['client'] === 'number' &&
    typeof e['name'] === 'string' &&
    typeof e['mode'] === 'string' &&
    Array.isArray(e['selection'])
  );
}

/** `presence` topic payload (07 §6.3): every connected client's latest presence. */
export function isPresenceMsg(v: unknown): v is PresenceMsg {
  if (typeof v !== 'object' || v === null) return false;
  const clients = (v as Record<string, unknown>)['clients'];
  return Array.isArray(clients) && clients.every(isPresenceEntry);
}
