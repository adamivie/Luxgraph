/**
 * `telemetry_frames` payload decoder (LXB1 kind 7; 01 §10.8, §17.1; 07 §8.8;
 * docs/dev/M1c-C1.md §2.5). Mirror of `lux_api::stream::telemetry::decode`,
 * tested against the Rust-generated fixture `fixtures/telemetry/`.
 *
 * Little-endian:
 *
 * ```text
 * header (16 B): u8 version=1 | u8 gpu_timing | u8 gpu_lag | u8 0 | u16 record_count
 *                | u16 dropped | u32 frame_budget_ns | u32 0
 * record (72 B + 16 B × node_count):
 *   u64 frame | u32 epoch_lo | i32 wake_lateness_ns | u32 phase_ns[8] | u32 arr_ns
 *   | u32 cpu_render_ns | u32 gpu_frame_ns | u16 events_drained | u16 events_dropped
 *   | u16 flags | u16 node_count | u32 other_nodes_ns
 *   node: u32 instance | u32 node (bit 31 = fused GPU kernel id) | u32 cpu_ns | u32 gpu_ns
 * ```
 *
 * "Not measured" GPU time is {@link GPU_NONE} (never 0): a measured 0 ns and
 * "unavailable" stay distinct, so the overlay can say so honestly. Values are
 * never clamped. Errors are values, never exceptions (07 §27.3).
 *
 * DOM-free (ES2023): runs on the main thread and in node tests alike.
 *
 * Owner: nodeeditor agent.
 */

export const TELEMETRY_VERSION = 1;
export const TELEMETRY_HEADER_LEN = 16;
export const TELEMETRY_RECORD_LEN = 72;
export const TELEMETRY_NODE_LEN = 16;
/** `gpu_ns` / `gpu_frame_ns` meaning "not measured". */
export const GPU_NONE = 0xffff_ffff;
/** Bit of {@link TelemetryNodeEntry.node} marking a fused GPU kernel (low bits: kernel id). */
export const KERNEL_BIT = 0x8000_0000;

/** Header byte 1: whether GPU times are measured. */
export const GpuTiming = {
  /** CPU backend: there is no GPU work to time. */
  cpuBackend: 0,
  /** Timestamp queries in use; GPU values valid unless {@link GPU_NONE}. */
  measured: 1,
  /** The adapter has no timestamp queries. */
  unsupported: 2,
  /** Supported but switched off (`telemetry.gpu_timestamps = false`). */
  disabled: 3,
} as const;
export type GpuTimingCode = (typeof GpuTiming)[keyof typeof GpuTiming];

/** `FrameFlags` bits of a record. */
export const TelemetryFrameFlag = { late: 1, degraded: 2, black: 4, frozen: 8 } as const;

export interface TelemetryNodeEntry {
  /** `telemetry.layout` instance idx. */
  readonly instance: number;
  /** Node index of the instance, or `KERNEL_BIT | kernel id`. */
  readonly node: number;
  readonly cpu_ns: number;
  /** {@link GPU_NONE} when not measured. */
  readonly gpu_ns: number;
}

export interface TelemetryRecord {
  readonly frame: number;
  readonly epoch: number;
  readonly wake_lateness_ns: number;
  /** swap, drain, modulation, graphs, mixer, color, publish, other. */
  readonly phase_ns: readonly number[];
  readonly arr_ns: number;
  readonly cpu_render_ns: number;
  /** {@link GPU_NONE} when not measured. */
  readonly gpu_frame_ns: number;
  readonly events_drained: number;
  readonly events_dropped: number;
  readonly flags: number;
  /** CPU time of the nodes not listed. */
  readonly other_nodes_ns: number;
  readonly nodes: readonly TelemetryNodeEntry[];
}

export interface TelemetryMessage {
  readonly gpu_timing: GpuTimingCode;
  /** GPU values of a record belong to frame `frame - gpu_lag`. */
  readonly gpu_lag: number;
  /** Records dropped since the previous message. */
  readonly dropped: number;
  /** 1e9 / render rate: the "% of frame budget" denominator. */
  readonly frame_budget_ns: number;
  readonly records: readonly TelemetryRecord[];
}

export type TelemetryDecodeError =
  | { readonly error: 'short'; readonly at: number }
  | { readonly error: 'version'; readonly version: number }
  | { readonly error: 'gpu_timing'; readonly value: number }
  | { readonly error: 'trailing'; readonly bytes: number };

export function isTelemetryError(v: TelemetryMessage | TelemetryDecodeError): v is TelemetryDecodeError {
  return 'error' in v;
}

/** True for a node entry naming a fused GPU kernel. */
export function isKernelEntry(node: number): boolean {
  return node >= KERNEL_BIT;
}

/** The kernel id of a kernel entry. */
export function kernelId(node: number): number {
  return node - KERNEL_BIT;
}

/** The node value of kernel `id`'s entry (`KERNEL_BIT | id` as an unsigned u32). */
export function kernelNode(id: number): number {
  return KERNEL_BIT + (id % KERNEL_BIT);
}

/** A GPU time in ns, or null when not measured. */
export function gpuNs(v: number): number | null {
  return v === GPU_NONE ? null : v;
}

/** Decodes one `telemetry_frames` payload (the bytes after the LXB1 header). */
export function decodeTelemetryFrames(b: Uint8Array): TelemetryMessage | TelemetryDecodeError {
  const view = new DataView(b.buffer, b.byteOffset, b.byteLength);
  let at = 0;
  const need = (n: number): boolean => at + n <= b.byteLength;
  if (!need(TELEMETRY_HEADER_LEN)) return { error: 'short', at };
  const version = view.getUint8(0);
  if (version !== TELEMETRY_VERSION) return { error: 'version', version };
  const timing = view.getUint8(1);
  if (timing > 3) return { error: 'gpu_timing', value: timing };
  const gpuLag = view.getUint8(2);
  const count = view.getUint16(4, true);
  const dropped = view.getUint16(6, true);
  const budget = view.getUint32(8, true);
  at = TELEMETRY_HEADER_LEN;
  const records: TelemetryRecord[] = [];
  for (let r = 0; r < count; r += 1) {
    if (!need(TELEMETRY_RECORD_LEN)) return { error: 'short', at };
    const frame = view.getUint32(at, true) + view.getUint32(at + 4, true) * 0x1_0000_0000;
    const epoch = view.getUint32(at + 8, true);
    const lateness = view.getInt32(at + 12, true);
    const phase: number[] = [];
    for (let i = 0; i < 8; i += 1) phase.push(view.getUint32(at + 16 + i * 4, true));
    const arr = view.getUint32(at + 48, true);
    const cpuRender = view.getUint32(at + 52, true);
    const gpuFrame = view.getUint32(at + 56, true);
    const drained = view.getUint16(at + 60, true);
    const eventsDropped = view.getUint16(at + 62, true);
    const flags = view.getUint16(at + 64, true);
    const n = view.getUint16(at + 66, true);
    const other = view.getUint32(at + 68, true);
    at += TELEMETRY_RECORD_LEN;
    if (!need(n * TELEMETRY_NODE_LEN)) return { error: 'short', at };
    const nodes: TelemetryNodeEntry[] = [];
    for (let i = 0; i < n; i += 1) {
      nodes.push({
        instance: view.getUint32(at, true),
        node: view.getUint32(at + 4, true),
        cpu_ns: view.getUint32(at + 8, true),
        gpu_ns: view.getUint32(at + 12, true),
      });
      at += TELEMETRY_NODE_LEN;
    }
    records.push({
      frame,
      epoch,
      wake_lateness_ns: lateness,
      phase_ns: phase,
      arr_ns: arr,
      cpu_render_ns: cpuRender,
      gpu_frame_ns: gpuFrame,
      events_drained: drained,
      events_dropped: eventsDropped,
      flags,
      other_nodes_ns: other,
      nodes,
    });
  }
  if (at !== b.byteLength) return { error: 'trailing', bytes: b.byteLength - at };
  return { gpu_timing: timing as GpuTimingCode, gpu_lag: gpuLag, dropped, frame_budget_ns: budget, records };
}

/** Encodes a payload (mock engine and tests; the inverse of {@link decodeTelemetryFrames}). */
export function encodeTelemetryFrames(m: TelemetryMessage): Uint8Array {
  const nodeCount = m.records.reduce((s, r) => s + r.nodes.length, 0);
  const out = new Uint8Array(
    TELEMETRY_HEADER_LEN + m.records.length * TELEMETRY_RECORD_LEN + nodeCount * TELEMETRY_NODE_LEN,
  );
  const v = new DataView(out.buffer);
  v.setUint8(0, TELEMETRY_VERSION);
  v.setUint8(1, m.gpu_timing);
  v.setUint8(2, m.gpu_lag);
  v.setUint16(4, m.records.length, true);
  v.setUint16(6, Math.min(0xffff, m.dropped), true);
  v.setUint32(8, m.frame_budget_ns, true);
  let at = TELEMETRY_HEADER_LEN;
  for (const r of m.records) {
    v.setUint32(at, r.frame % 0x1_0000_0000, true);
    v.setUint32(at + 4, Math.floor(r.frame / 0x1_0000_0000), true);
    v.setUint32(at + 8, r.epoch, true);
    v.setInt32(at + 12, r.wake_lateness_ns, true);
    for (let i = 0; i < 8; i += 1) v.setUint32(at + 16 + i * 4, r.phase_ns[i] ?? 0, true);
    v.setUint32(at + 48, r.arr_ns, true);
    v.setUint32(at + 52, r.cpu_render_ns, true);
    v.setUint32(at + 56, m.gpu_timing === GpuTiming.measured ? r.gpu_frame_ns : GPU_NONE, true);
    v.setUint16(at + 60, r.events_drained, true);
    v.setUint16(at + 62, r.events_dropped, true);
    v.setUint16(at + 64, r.flags, true);
    v.setUint16(at + 66, r.nodes.length, true);
    v.setUint32(at + 68, r.other_nodes_ns, true);
    at += TELEMETRY_RECORD_LEN;
    for (const n of r.nodes) {
      v.setUint32(at, n.instance, true);
      v.setUint32(at + 4, n.node, true);
      v.setUint32(at + 8, n.cpu_ns, true);
      // As the engine: GPU values are "not measured" unless the header says measured.
      v.setUint32(at + 12, m.gpu_timing === GpuTiming.measured ? n.gpu_ns : GPU_NONE, true);
      at += TELEMETRY_NODE_LEN;
    }
  }
  return out;
}
