/**
 * Per-node perf overlay model (07 §8.8 R9, M1c-C1 X5): folds `telemetry_frames`
 * records into a per-`(instance, node)` EWMA (α = 0.1) of CPU and GPU time and
 * maps it onto the graph the editor shows through `telemetry.layout`.
 *
 * - Node indices map to document nodes through `origins` (inner nodes of an
 *   inline subgraph, hidden auto-converters by the edge they convert); without
 *   origins `nodes[i]` is a node of the document graph itself.
 * - Inside the edited target, a node's time is its own; nodes deeper in a
 *   nested inline subgraph add up on their host (the host card shows the cost
 *   of everything inside it). Hidden converters add up on their edge (glyph).
 * - A fused kernel entry (`KERNEL_BIT`) is shared by its nodes in proportion
 *   to node count and marked approximate ("≈") with its kernel id (bracket).
 * - Every instance of the edited graph counts (filtered to the focused one
 *   when the editor focuses an instance): the overlay shows what the graph
 *   costs the frame.
 * - The EWMA restarts when the program epoch changes (a recompile renumbers
 *   nodes). Values are never clamped.
 *
 * Pure (no React, no DOM): the store drives it, components read snapshots.
 *
 * Owner: nodeeditor (M1c-C1).
 */

import { type EntityId } from '@/model';
import { GPU_NONE, GpuTiming, type GpuTimingCode, isKernelEntry, kernelId, type TelemetryMessage } from '@/preview';

/** EWMA weight of a new sample (07 §8.8). */
export const PERF_ALPHA = 0.1;
/** Heat thresholds in % of the frame budget (07 §8.8): green below 2 %, amber below 10 %, red at 10 % and above. */
export const HEAT_WARM_PCT = 2;
export const HEAT_HOT_PCT = 10;
/** The diagnostic that flags a node over its frame share (07 §8.8 "or W0901"). */
export const SLOW_NODE_CODE = 'W0901';

/** Where a compiled node index comes from (`TelemetryNodeOrigin`). */
export interface NodeOrigin {
  readonly at: readonly EntityId[];
  readonly node: EntityId;
  readonly edge: EntityId | null;
}

export interface LayoutInstance {
  readonly idx: number;
  readonly owner: unknown;
  readonly graph: EntityId;
  readonly origins: readonly NodeOrigin[];
  /** Kernel id → node indices fused into it. */
  readonly kernels: ReadonlyMap<number, readonly number[]>;
}

export interface PerfLayout {
  readonly epoch: number;
  readonly instances: readonly LayoutInstance[];
}

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

function strings(v: unknown): readonly string[] {
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
}

function u32(v: unknown): number | null {
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 ? v : null;
}

/** Narrows a `telemetry.layout` value (RPC result or notification params); null when malformed. */
export function parsePerfLayout(v: unknown): PerfLayout | null {
  const r = rec(v);
  const epoch = u32(r?.['epoch']);
  if (r === null || epoch === null || !Array.isArray(r['instances'])) return null;
  const instances: LayoutInstance[] = [];
  for (const raw of r['instances'] as unknown[]) {
    const i = rec(raw);
    const idx = u32(i?.['idx']);
    if (i === null || idx === null || typeof i['graph'] !== 'string') continue;
    const nodes = strings(i['nodes']);
    const rawOrigins = Array.isArray(i['origins']) ? (i['origins'] as unknown[]) : [];
    const origins: NodeOrigin[] =
      rawOrigins.length === 0
        ? nodes.map((node) => ({ at: [], node, edge: null }))
        : rawOrigins.map((o) => {
            const or = rec(o);
            return {
              at: strings(or?.['at']),
              node: typeof or?.['node'] === 'string' ? or['node'] : '',
              edge: typeof or?.['edge'] === 'string' ? or['edge'] : null,
            };
          });
    const kernels = new Map<number, readonly number[]>();
    for (const k of Array.isArray(i['kernels']) ? (i['kernels'] as unknown[]) : []) {
      const kr = rec(k);
      const id = u32(kr?.['id']);
      if (id === null || !Array.isArray(kr?.['nodes'])) continue;
      kernels.set(
        id,
        (kr['nodes'] as unknown[]).flatMap((n) => {
          const x = u32(n);
          return x === null ? [] : [x];
        }),
      );
    }
    instances.push({ idx, owner: i['owner'] ?? null, graph: i['graph'], origins, kernels });
  }
  return { epoch, instances };
}

/** One overlay value of a node (or a converter edge). */
export interface NodePerf {
  /** Smoothed CPU ns. */
  readonly cpuNs: number;
  /** Smoothed GPU ns; null when nothing of this node was measured on the GPU. */
  readonly gpuNs: number | null;
  /** Shared from a fused kernel (shown with "≈"). */
  readonly approx: boolean;
  /** The fused kernel the node belongs to (bracket outline), if any. */
  readonly kernel: number | null;
  /** The value includes nodes of a nested inline subgraph (host card). */
  readonly nested: boolean;
  /** Instances summed. */
  readonly instances: number;
}

export interface PerfView {
  /** Null until the first message. */
  readonly gpuTiming: GpuTimingCode | null;
  readonly frameBudgetNs: number;
  readonly byNode: ReadonlyMap<EntityId, NodePerf>;
  readonly byEdge: ReadonlyMap<EntityId, NodePerf>;
  /** Records folded since the epoch started. */
  readonly frames: number;
  /** The edited graph has no running instance in the layout. */
  readonly idle: boolean;
}

export const EMPTY_PERF_VIEW: PerfView = {
  gpuTiming: null,
  frameBudgetNs: 0,
  byNode: new Map(),
  byEdge: new Map(),
  frames: 0,
  idle: true,
};

interface Ewma {
  cpu: number;
  gpu: number | null;
}

function fold(prev: number | null, sample: number, alpha: number): number {
  return prev === null ? sample : prev + alpha * (sample - prev);
}

/** What the view is computed for: the edited graph, its inline chain, and an optional instance filter. */
export interface PerfScope {
  readonly graph: EntityId;
  readonly chain: readonly EntityId[];
  /** `GraphOwner` JSON of the focused instance (null: every instance of the graph). */
  readonly owner: unknown;
}

/** JSON with object keys sorted, so owners compare by content whatever their key order. */
function canonical(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canonical).join(',')}]`;
  if (typeof v === 'object' && v !== null) {
    const r = v as Record<string, unknown>;
    return `{${Object.keys(r)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${canonical(r[k])}`)
      .join(',')}}`;
  }
  return v === undefined ? 'null' : JSON.stringify(v);
}

/** The engine serializes owners with its own key order (`clip` before `track`). */
function sameOwner(a: unknown, b: unknown): boolean {
  return canonical(a) === canonical(b);
}

/** The layout instances a scope covers. */
export function scopeInstances(layout: PerfLayout | null, scope: PerfScope): readonly LayoutInstance[] {
  if (layout === null) return [];
  return layout.instances.filter(
    (i) => i.graph === scope.graph && (scope.owner === null || sameOwner(i.owner, scope.owner)),
  );
}

export class PerfAggregator {
  private layout: PerfLayout | null = null;
  private epoch: number | null = null;
  /** `instance:node` (node index) and `instance:kKernel` → smoothed times. */
  private readonly ewma = new Map<string, Ewma>();
  private gpuTiming: GpuTimingCode | null = null;
  private budget = 0;
  private frames = 0;
  private readonly alpha: number;

  constructor(alpha: number = PERF_ALPHA) {
    this.alpha = alpha;
  }

  setLayout(layout: PerfLayout | null): void {
    this.layout = layout;
  }

  /** Forgets every value (a new connection, another graph). */
  reset(): void {
    this.ewma.clear();
    this.epoch = null;
    this.frames = 0;
    this.gpuTiming = null;
  }

  ingest(msg: TelemetryMessage): void {
    this.gpuTiming = msg.gpu_timing;
    this.budget = msg.frame_budget_ns;
    const measured = msg.gpu_timing === GpuTiming.measured;
    for (const r of msg.records) {
      if (this.epoch !== r.epoch) {
        this.ewma.clear();
        this.frames = 0;
        this.epoch = r.epoch;
      }
      const seen = new Set<string>();
      for (const n of r.nodes) {
        const key = isKernelEntry(n.node)
          ? `${String(n.instance)}:k${String(kernelId(n.node))}`
          : `${String(n.instance)}:${String(n.node)}`;
        seen.add(key);
        const prev = this.ewma.get(key);
        const gpu = measured && n.gpu_ns !== GPU_NONE ? n.gpu_ns : null;
        this.ewma.set(key, {
          cpu: fold(prev?.cpu ?? null, n.cpu_ns, this.alpha),
          gpu: gpu === null ? (prev?.gpu ?? null) : fold(prev?.gpu ?? null, gpu, this.alpha),
        });
      }
      // Entries outside this frame's list (cheap nodes beyond the top-N, or not run) decay towards 0.
      for (const [key, e] of this.ewma) {
        if (seen.has(key)) continue;
        e.cpu = fold(e.cpu, 0, this.alpha);
        if (e.gpu !== null) e.gpu = fold(e.gpu, 0, this.alpha);
      }
      this.frames += 1;
    }
  }

  /** The overlay values of the nodes of `scope` (empty when the layout is of another epoch). */
  view(scope: PerfScope): PerfView {
    const layout = this.layout;
    const instances = scopeInstances(layout, scope);
    if (layout === null || this.gpuTiming === null || (this.epoch !== null && layout.epoch !== this.epoch))
      return {
        ...EMPTY_PERF_VIEW,
        gpuTiming: this.gpuTiming,
        frameBudgetNs: this.budget,
        idle: instances.length === 0,
      };
    const byNode = new Map<EntityId, MutablePerf>();
    const byEdge = new Map<EntityId, MutablePerf>();
    const depth = scope.chain.length;
    const add = (
      inst: LayoutInstance,
      index: number,
      cpu: number,
      gpu: number | null,
      kernel: number | null,
      counted: Set<string>,
    ): void => {
      const o = inst.origins[index];
      if (o === undefined || o.at.length < depth) return;
      for (let i = 0; i < depth; i += 1) if (o.at[i] !== scope.chain[i]) return;
      const nested = o.at.length > depth;
      const target = nested ? byNode : o.edge !== null ? byEdge : byNode;
      const id = nested ? (o.at[depth] ?? '') : (o.edge ?? o.node);
      if (id === '') return;
      const cur = target.get(id) ?? { cpuNs: 0, gpuNs: null, approx: false, kernel: null, nested: false, instances: 0 };
      cur.cpuNs += cpu;
      if (gpu !== null) cur.gpuNs = (cur.gpuNs ?? 0) + gpu;
      if (kernel !== null) {
        cur.approx = true;
        if (!nested) cur.kernel = kernel;
      }
      cur.nested ||= nested;
      const once = `${String(inst.idx)}>${id}`;
      if (!counted.has(once)) {
        counted.add(once);
        cur.instances += 1;
      }
      target.set(id, cur);
    };
    for (const inst of instances) {
      const counted = new Set<string>();
      const prefix = `${String(inst.idx)}:`;
      for (const [key, e] of this.ewma) {
        if (!key.startsWith(prefix)) continue;
        const rest = key.slice(prefix.length);
        if (rest.startsWith('k')) {
          const id = Number(rest.slice(1));
          const members = inst.kernels.get(id) ?? [];
          if (members.length === 0) continue;
          const share = 1 / members.length;
          for (const m of members) add(inst, m, e.cpu * share, e.gpu === null ? null : e.gpu * share, id, counted);
        } else {
          add(inst, Number(rest), e.cpu, e.gpu, null, counted);
        }
      }
    }
    return {
      gpuTiming: this.gpuTiming,
      frameBudgetNs: this.budget,
      byNode,
      byEdge,
      frames: this.frames,
      idle: instances.length === 0,
    };
  }
}

interface MutablePerf {
  cpuNs: number;
  gpuNs: number | null;
  approx: boolean;
  kernel: number | null;
  nested: boolean;
  instances: number;
}

// ---------------------------------------------------------------------------------------------
// Display

export type PerfHeat = 'cool' | 'warm' | 'hot';

/** How the GPU part shows: hidden on the CPU backend, a value, or "GPU —" with why. */
export type GpuShown =
  | { readonly kind: 'hidden' }
  | { readonly kind: 'value'; readonly ns: number | null }
  | { readonly kind: 'unavailable'; readonly reason: string };

export const GPU_UNAVAILABLE_TEXT = 'GPU timing unavailable on this adapter';
export const GPU_DISABLED_TEXT = 'GPU timing is disabled in the engine settings (telemetry.gpu_timestamps)';

export function gpuShown(timing: GpuTimingCode | null, ns: number | null): GpuShown {
  switch (timing) {
    case null:
    case GpuTiming.cpuBackend:
      return { kind: 'hidden' };
    case GpuTiming.measured:
      return { kind: 'value', ns };
    case GpuTiming.unsupported:
      return { kind: 'unavailable', reason: GPU_UNAVAILABLE_TEXT };
    case GpuTiming.disabled:
      return { kind: 'unavailable', reason: GPU_DISABLED_TEXT };
  }
}

/** `0.42 ms`, `12.3 ms`, `8 µs` (never clamped). */
export function formatNs(ns: number): string {
  if (ns < 1_000) return `${String(Math.round(ns))} ns`;
  if (ns < 100_000) return `${String(Math.round(ns / 1_000))} µs`;
  const ms = ns / 1_000_000;
  return `${ms < 10 ? ms.toFixed(2) : ms.toFixed(1)} ms`;
}

/** `3 %`, `<1 %`, `140 %` of the frame budget. */
export function formatPct(pct: number): string {
  if (pct > 0 && pct < 0.5) return '<1 %';
  return `${String(Math.round(pct))} %`;
}

/** Percent of the frame budget a value takes (CPU plus measured GPU). */
export function budgetPct(p: NodePerf, budgetNs: number): number {
  return budgetNs <= 0 ? 0 : ((p.cpuNs + (p.gpuNs ?? 0)) / budgetNs) * 100;
}

export function heatOf(pct: number, flagged: boolean): PerfHeat {
  if (flagged || pct >= HEAT_HOT_PCT) return 'hot';
  return pct >= HEAT_WARM_PCT ? 'warm' : 'cool';
}

/** What a node card's perf badge shows. */
export interface PerfBadgeModel {
  /** `0.42 ms · 3 %` (with a leading "≈" for fused kernels). */
  readonly text: string;
  readonly heat: PerfHeat;
  readonly gpu: GpuShown;
  readonly kernel: number | null;
  /** Tooltip and accessible description. */
  readonly detail: string;
}

export function badgeOf(
  p: NodePerf,
  view: Pick<PerfView, 'gpuTiming' | 'frameBudgetNs'>,
  flagged: boolean,
): PerfBadgeModel {
  const total = p.cpuNs + (p.gpuNs ?? 0);
  const pct = budgetPct(p, view.frameBudgetNs);
  const approx = p.approx ? '≈' : '';
  const gpu = gpuShown(view.gpuTiming, p.gpuNs);
  const parts = [`CPU ${formatNs(p.cpuNs)}`];
  if (gpu.kind === 'value' && gpu.ns !== null) parts.push(`GPU ${formatNs(gpu.ns)}`);
  if (gpu.kind === 'unavailable') parts.push(gpu.reason);
  if (p.approx)
    parts.push(`shared fused kernel${p.kernel === null ? '' : ` ${String(p.kernel)}`} (estimated per node)`);
  if (p.nested) parts.push('includes the nodes inside this subgraph');
  if (p.instances > 1) parts.push(`summed over ${String(p.instances)} instances`);
  if (flagged) parts.push(`${SLOW_NODE_CODE}: over its frame share`);
  return {
    text: `${approx}${formatNs(total)} · ${formatPct(pct)}`,
    heat: heatOf(pct, flagged),
    gpu,
    kernel: p.kernel,
    detail: `${formatPct(pct)} of the ${formatNs(view.frameBudgetNs)} frame budget: ${parts.join(', ')}`,
  };
}

/** The node card badges of a view (`flagged`: nodes with a {@link SLOW_NODE_CODE} diagnostic). */
export function perfBadges(
  view: PerfView,
  diagnostics: ReadonlyMap<EntityId, readonly { readonly diagnostic: { readonly code: string } }[]>,
): ReadonlyMap<EntityId, PerfBadgeModel> {
  const out = new Map<EntityId, PerfBadgeModel>();
  for (const [id, p] of view.byNode) {
    const flagged = (diagnostics.get(id) ?? []).some((d) => d.diagnostic.code === SLOW_NODE_CODE);
    out.set(id, badgeOf(p, view, flagged));
  }
  return out;
}

/**
 * The converter-edge badges of a view (C1 §6.8): the cost of the hidden
 * auto-converter nodes the compiler inserted on each wire, drawn next to the
 * wire's converter glyph. A wire whose conversion is only a register binding
 * has no node and so no entry.
 */
export function perfEdgeBadges(view: PerfView): ReadonlyMap<EntityId, PerfBadgeModel> {
  const out = new Map<EntityId, PerfBadgeModel>();
  for (const [id, p] of view.byEdge) out.set(id, badgeOf(p, view, false));
  return out;
}
