/**
 * Wire types of the control protocol (01 §10, §21) used by the Studio.
 *
 * These mirror `lux-api::proto` (serde names) by hand until the generated
 * `src/gen/proto.ts` (01 §10.2, specta) lands; then this file re-exports the
 * generated types and keeps only the runtime guards. Every message received
 * from the engine is `unknown` until a guard below has narrowed it.
 */

/** Protocol version this client speaks (`luxgraph.v1`, minor negotiated in `hello`). */
export const PROTOCOL = { major: 1, minor: 0 } as const;

export type DocRev = number;
export type ClientId = number;
/** RFC 6901 JSON Pointer into the canonical document (01 §5.2). */
export type DocPath = string;
/** A live-parameter path (01 §5.2). */
export type ParamPath = string;

/** 01 §6.5 `ClientKind` serde names, as `lux-api::wire::ClientKind` serializes them (CoPilot is `copilot`). */
export type ClientKind = 'studio' | 'studio-web' | 'studio-show' | 'remote' | 'agent' | 'copilot' | 'osc' | 'script';

/**
 * Client-chosen gesture id (`lux-api` `GestureBegin.gesture: u64`). Kept below
 * 2⁵³ so it survives JSON number round-trips exactly.
 */
export type GestureId = number;
/** Transaction id returned by `txn.begin` (`u64`). */
export type TxnId = number;

export interface ProtocolVersion {
  readonly major: number;
  readonly minor: number;
}

export interface ClientInfo {
  readonly name: string;
  readonly version: string;
  readonly kind: ClientKind;
  /** Install instance ULID. */
  readonly instance?: string;
}

export type HelloAuth = { readonly token: string } | { readonly pairing_code: string };

export interface ResumeRequest {
  readonly session: string;
  readonly last_seq: number;
  readonly doc_rev: DocRev;
}

export interface HelloParams {
  readonly protocol: ProtocolVersion;
  readonly client: ClientInfo;
  readonly auth?: HelloAuth;
  readonly resume?: ResumeRequest;
  readonly features: readonly string[];
}

export interface HelloLimits {
  readonly max_text?: number;
  readonly max_subs?: number;
  readonly rate?: { readonly cmd_per_s?: number; readonly live_per_s?: number };
}

export interface HelloResult {
  readonly session: string;
  readonly client_id: ClientId;
  readonly server?: {
    readonly name?: string;
    readonly version?: string;
    readonly build?: string;
    readonly os?: string;
  };
  readonly protocol: ProtocolVersion;
  readonly role: string;
  readonly permissions: readonly string[];
  readonly features: readonly string[];
  readonly doc_rev: DocRev;
  readonly show_epoch: number;
  readonly resume?: 'ok' | 'resync_required';
  readonly limits?: HelloLimits;
}

/** Features this client asks for (01 §10.2). */
export const CLIENT_FEATURES = ['patches.v1', 'binary.v1', 'presence'] as const;

/** RFC 6902 operation (01 §10.5). */
export type PatchOp =
  | { readonly op: 'add'; readonly path: DocPath; readonly value: unknown }
  | { readonly op: 'replace'; readonly path: DocPath; readonly value: unknown }
  | { readonly op: 'remove'; readonly path: DocPath }
  | { readonly op: 'move'; readonly from: DocPath; readonly path: DocPath }
  | { readonly op: 'copy'; readonly from: DocPath; readonly path: DocPath }
  | { readonly op: 'test'; readonly path: DocPath; readonly value: unknown };

/** 07 R1 `PatchOrigin`. */
export interface PatchOrigin {
  readonly client: ClientId;
  readonly kind: ClientKind;
  readonly label?: string | null;
  /** The originating envelope's seq; sent to the originating client. */
  readonly seq?: number | null;
}

/** `doc.patch` notification params (01 §10.4–§10.5). */
export interface DocPatchMsg {
  readonly rev: DocRev;
  readonly base_rev: DocRev;
  readonly origin: PatchOrigin;
  readonly ops: readonly PatchOp[];
  readonly filtered?: boolean;
}

export interface DocResetMsg {
  readonly rev: DocRev;
  readonly reason: string;
}

export interface DocSnapshotResult {
  readonly rev: DocRev;
  readonly doc: unknown;
}

/**
 * 01 §6.1 `Command`. `lux-api::wire::Command` (the schema source of truth, 01
 * §10.2) serializes it `tag = "kind", content = "args", rename_all = "snake_case"`,
 * so the generic property write is `{"kind":"set","args":{path,value}}`.
 */
export type Command =
  | {
      readonly kind: 'set';
      readonly args: { readonly path: DocPath; readonly value: unknown; readonly expect?: unknown };
    }
  | { readonly kind: string; readonly args?: unknown };

/** `lux-api::wire::GroupRef` (snake_case externally tagged): `{"gesture": 7}` / `{"txn": 3}`. */
export type GroupRef = { readonly gesture: GestureId } | { readonly txn: TxnId };

/** `cmd.apply` params: `CommandEnvelope` minus `client` (01 §6.3). */
export interface CommandEnvelope {
  readonly seq: number;
  readonly commands: readonly Command[];
  readonly label?: string;
  readonly undo?: 'record' | 'skip';
  readonly group?: GroupRef;
  readonly base_rev?: DocRev;
  readonly dry_run?: boolean;
}

export interface ApplyResult {
  readonly rev: DocRev;
  readonly created: readonly string[];
  readonly undo_entry?: number | null;
  readonly diagnostics: readonly unknown[];
}

export interface SysPingResult {
  readonly t: number;
  /** Engine `MonoNs` when the ping was handled (u64, may exceed 2⁵³ only after ~104 days). */
  readonly server_ns: number;
}

/** `live.state` transport snapshot (06 §7.2 + 07 R5 `at_ns`, f64 `beat`). */
export interface TransportSnap {
  readonly playing: boolean;
  readonly beat: number;
  readonly bpm: number;
  readonly at_ns: number;
  readonly time_sig?: { readonly num: number; readonly den: number };
}

export interface CtlSlotsMsg {
  readonly epoch: number;
  readonly slots: readonly { readonly slot: number; readonly path: ParamPath }[];
}

export interface GesturePreemptedMsg {
  readonly gesture: GestureId;
  readonly path: ParamPath;
  readonly by: ClientId;
}

export interface HistoryChangedMsg {
  readonly can_undo: boolean;
  readonly can_redo: boolean;
  readonly top_label?: string | null;
  readonly top_origin?: unknown;
}

export interface DiagMsg {
  readonly epoch: number;
  readonly rev: DocRev;
  readonly diagnostics: readonly Diagnostic[];
}

export interface Diagnostic {
  readonly severity: 'Error' | 'Warning' | 'Info';
  readonly code: string;
  readonly message: string;
  readonly target?: DocPath | null;
  readonly related?: readonly DocPath[];
  readonly epoch?: number;
}

/** `engine.status` (01 §10.4, `lux-api::proto::EngineStatus`). */
export interface EngineStatus {
  readonly version: string;
  readonly project?: string;
  readonly doc_rev: DocRev;
  readonly epoch: number;
  readonly dirty: boolean;
  readonly armed: boolean;
  readonly blackout: boolean;
  readonly safe_mode?: unknown;
  readonly render_stalled: boolean;
  readonly compiling: boolean;
  readonly render_hz: number;
}

// ---------------------------------------------------------------------------
// Runtime guards (engine input is untrusted until narrowed).

export function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function isNum(v: unknown): v is number {
  return typeof v === 'number' && Number.isFinite(v);
}

function isStr(v: unknown): v is string {
  return typeof v === 'string';
}

function isStrArray(v: unknown): v is string[] {
  return Array.isArray(v) && v.every(isStr);
}

export function isHelloResult(v: unknown): v is HelloResult {
  if (!isRecord(v)) return false;
  const p = v['protocol'];
  return (
    isStr(v['session']) &&
    isNum(v['client_id']) &&
    isRecord(p) &&
    isNum(p['major']) &&
    isNum(p['minor']) &&
    isStr(v['role']) &&
    isStrArray(v['permissions']) &&
    isStrArray(v['features']) &&
    isNum(v['doc_rev']) &&
    isNum(v['show_epoch']) &&
    (v['resume'] === undefined || v['resume'] === null || v['resume'] === 'ok' || v['resume'] === 'resync_required')
  );
}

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

export function isDocPatchMsg(v: unknown): v is DocPatchMsg {
  if (!isRecord(v)) return false;
  const o = v['origin'];
  return (
    isNum(v['rev']) &&
    isNum(v['base_rev']) &&
    isRecord(o) &&
    isNum(o['client']) &&
    Array.isArray(v['ops']) &&
    v['ops'].every(isPatchOp) &&
    (v['filtered'] === undefined || typeof v['filtered'] === 'boolean')
  );
}

export function isDocResetMsg(v: unknown): v is DocResetMsg {
  return isRecord(v) && isNum(v['rev']) && isStr(v['reason']);
}

export function isDocSnapshotResult(v: unknown): v is DocSnapshotResult {
  return isRecord(v) && isNum(v['rev']) && 'doc' in v;
}

export function isApplyResult(v: unknown): v is ApplyResult {
  return isRecord(v) && isNum(v['rev']);
}

export function isSysPingResult(v: unknown): v is SysPingResult {
  return isRecord(v) && isNum(v['t']) && isNum(v['server_ns']);
}

export function isCtlSlotsMsg(v: unknown): v is CtlSlotsMsg {
  return (
    isRecord(v) &&
    isNum(v['epoch']) &&
    Array.isArray(v['slots']) &&
    v['slots'].every((s) => isRecord(s) && isNum(s['slot']) && isStr(s['path']))
  );
}

export function isGesturePreemptedMsg(v: unknown): v is GesturePreemptedMsg {
  return isRecord(v) && isNum(v['gesture']) && isStr(v['path']) && isNum(v['by']);
}

export function isHistoryChangedMsg(v: unknown): v is HistoryChangedMsg {
  return isRecord(v) && typeof v['can_undo'] === 'boolean' && typeof v['can_redo'] === 'boolean';
}

export function isDiagMsg(v: unknown): v is DiagMsg {
  return (
    isRecord(v) &&
    isNum(v['epoch']) &&
    Array.isArray(v['diagnostics']) &&
    v['diagnostics'].every((d) => isRecord(d) && isStr(d['code']) && isStr(d['message']) && isStr(d['severity']))
  );
}

export function isEngineStatus(v: unknown): v is EngineStatus {
  return (
    isRecord(v) &&
    isNum(v['doc_rev']) &&
    isNum(v['epoch']) &&
    typeof v['armed'] === 'boolean' &&
    typeof v['blackout'] === 'boolean'
  );
}

export function isTransportSnap(v: unknown): v is TransportSnap {
  return isRecord(v) && typeof v['playing'] === 'boolean' && isNum(v['beat']) && isNum(v['bpm']) && isNum(v['at_ns']);
}
