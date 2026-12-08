/**
 * Error mapping (01 §21): JSON-RPC error objects `{ code, message, data: LuxError }`
 * become {@link LuxRpcError}s; client-side failures (timeout, disconnect,
 * refused while offline) use the same class with client codes so callers
 * handle one error type.
 */

import { isRecord } from './protocol';

/** `LuxError` variant names by JSON-RPC code (01 §21). */
export const LUX_ERROR_CODES = {
  ParseError: -32700,
  InvalidRequest: -32600,
  MethodNotFound: -32601,
  InvalidParams: -32602,
  Internal: -32603,
  Unauthorized: -32001,
  Forbidden: -32002,
  NotFound: -32004,
  Conflict: -32009,
  ValidationFailed: -32010,
  Busy: -32011,
  ShowLocked: -32012,
  VersionMismatch: -32013,
  ProjectLocked: -32014,
  ApprovalRequired: -32015,
  ApprovalDenied: -32016,
  ApprovalTimeout: -32017,
  ApprovalUnavailable: -32018,
  LoadFailed: -32020,
  RateLimited: -32029,
} as const;
export type LuxErrorName = keyof typeof LUX_ERROR_CODES;

/** Failures produced by the client itself (never sent by the engine). */
export const CLIENT_ERROR_CODES = {
  /** No response within the request timeout. */
  Timeout: -39001,
  /** The connection closed before the response arrived. */
  Disconnected: -39002,
  /** The request was refused locally because the client is not live (07 §4.2 queued-input rule). */
  NotConnected: -39003,
  /** The engine sent something that does not match the protocol. */
  ProtocolViolation: -39004,
} as const;
export type ClientErrorName = keyof typeof CLIENT_ERROR_CODES;

export type ErrorName = LuxErrorName | ClientErrorName | 'Unknown';

const BY_CODE = new Map<number, ErrorName>(
  [...Object.entries(LUX_ERROR_CODES), ...Object.entries(CLIENT_ERROR_CODES)].map(
    ([name, code]) => [code, name as ErrorName] as const,
  ),
);

export function errorNameForCode(code: number): ErrorName {
  return BY_CODE.get(code) ?? 'Unknown';
}

export class LuxRpcError extends Error {
  readonly code: number;
  readonly kind: ErrorName;
  /** The `LuxError` JSON (`data`), if the engine sent one. */
  readonly data: Readonly<Record<string, unknown>> | null;
  readonly method: string | null;

  constructor(code: number, message: string, data: Readonly<Record<string, unknown>> | null, method: string | null) {
    super(message);
    this.name = 'LuxRpcError';
    this.code = code;
    const tagged = data !== null && typeof data['code'] === 'string' ? data['code'] : null;
    this.kind = tagged !== null && tagged in LUX_ERROR_CODES ? (tagged as LuxErrorName) : errorNameForCode(code);
    this.data = data;
    this.method = method;
  }

  /** `retry_after_ms` of `Busy` / `RateLimited`, else null. */
  get retryAfterMs(): number | null {
    const v = this.data?.['retry_after_ms'];
    return typeof v === 'number' ? v : null;
  }

  /** Supported majors of `VersionMismatch`, else []. */
  get supportedMajors(): number[] {
    const v = this.data?.['supported'];
    return Array.isArray(v) ? v.filter((x): x is number => typeof x === 'number') : [];
  }

  /**
   * Whether the error means the request was rejected for reasons the user must
   * see at the originating control (07 §4.5: drop the pending op, inline error).
   */
  get isRejection(): boolean {
    return (
      this.kind === 'ValidationFailed' ||
      this.kind === 'Conflict' ||
      this.kind === 'ShowLocked' ||
      this.kind === 'Forbidden' ||
      this.kind === 'InvalidParams' ||
      this.kind === 'NotFound'
    );
  }

  static client(kind: ClientErrorName, message: string, method: string | null = null): LuxRpcError {
    return new LuxRpcError(CLIENT_ERROR_CODES[kind], message, null, method);
  }

  /** From a JSON-RPC `error` member; malformed objects map to `ProtocolViolation`. */
  static fromWire(err: unknown, method: string | null): LuxRpcError {
    if (!isRecord(err) || typeof err['code'] !== 'number') {
      return LuxRpcError.client('ProtocolViolation', 'malformed JSON-RPC error object', method);
    }
    const message = typeof err['message'] === 'string' ? err['message'] : 'engine error';
    const data = isRecord(err['data']) ? err['data'] : null;
    return new LuxRpcError(err['code'], message, data, method);
  }
}

/**
 * The engine's account of what is busy (`Busy.message`, A2 deviation 11: e.g. "all 8 track
 * preview buffers are in use (tracks "Glow", "Bass", …)"), or null for plain back-pressure
 * and for every other error.
 */
export function busyMessage(err: unknown): string | null {
  if (!(err instanceof LuxRpcError) || err.kind !== 'Busy') return null;
  const m = err.data?.['message'];
  return typeof m === 'string' && m.trim() !== '' ? m : null;
}
