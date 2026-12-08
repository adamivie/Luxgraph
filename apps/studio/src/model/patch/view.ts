/**
 * Read models of the Output/Patch mode (07 §11, 09 C.4): port strips with
 * proportional run segments and derived address ranges, the universe map
 * rows, the address readout text, installer-sheet rows and the colour-order
 * wizard state machine. Pure: inputs are the validated `StageDoc`, the R18
 * results (`patch.summary {detail}`, `patch.lookup`, `patch.find`) and the
 * `devices` topic; outputs are plain data the views draw.
 *
 * Numbering shown to people (09 C.2, 03 §12.1): ports are stored 0-based
 * (`Port.index`) and shown 1-based ("Port 1"); runs, strings and pixels are
 * shown 1-based; universes and channels are already 1-based on the wire;
 * byte-stream offsets are stored 0-based and shown 1-based ("byte 1,231").
 *
 * Owner: patch agent.
 */

import {
  type AddrPartInfo,
  type ControllerSummaryInfo,
  type DeviceHealthInfo,
  type PatchFindResult,
  type PixelAddrInfo,
  type PortSummaryInfo,
  type RunStartInfo,
  type RunStatus,
  type RunSummaryInfo,
  type SeenColor,
  type UniverseSpanInfo,
} from '@/gen/proto';

import { type EntityId, type Json } from '../json';
import { modelNodeCount, modelStrings } from '../stage/models';
import {
  type ColorOrderJson,
  type Controller,
  type Port,
  type PortRun,
  type PropModel,
  type StageDoc,
  type StartAddress,
} from '../stage/doc';

// ------------------------------------------------------------------ numbering and formatting

/** "Port 3" for the stored `Port.index` 2. */
export function portLabel(index: number): string {
  return `Port ${String(index + 1)}`;
}

const GROUPED = new Intl.NumberFormat('en-US', { maximumFractionDigits: 0 });

/** `1230` → `"1,230"` (tabular readouts). */
export function grouped(n: number): string {
  return GROUPED.format(n);
}

/** `"U3.409"` for a universe address. */
export function formatUniverseAddress(universe: number, channel: number): string {
  return `U${String(universe)}.${String(channel)}`;
}

/** `"U3 ch 409–411"` for one address part. */
export function formatPart(p: AddrPartInfo): string {
  const last = p.channel + Math.max(1, p.len) - 1;
  return last === p.channel
    ? `U${String(p.universe)} ch ${String(p.channel)}`
    : `U${String(p.universe)} ch ${String(p.channel)}–${String(last)}`;
}

/** `"byte 1,231"` for the 0-based stream offset 1230. */
export function formatByte(offset: number): string {
  return `byte ${grouped(offset + 1)}`;
}

/** `"GRB"` → `"G R B"`. */
export function spacedOrder(order: string): string {
  return order.split('').join(' ');
}

/** A requested start as shown on a strip ("Auto", "Pin U3.1"). */
export function startLabel(start: StartAddress | RunStartInfo): string {
  return start.kind === 'pin' ? `Pin ${formatUniverseAddress(start.universe, start.channel)}` : 'Auto';
}

const EMITTER_LETTERS: Readonly<Record<string, string>> = {
  R: 'R',
  G: 'G',
  B: 'B',
  W: 'W',
  Ww: 'WW',
  Cw: 'CW',
  A: 'A',
  Uv: 'UV',
  Lime: 'L',
};

/**
 * The wire order a port's `color_order` names (`"Grb"` → `"GRB"`,
 * `{"Custom": ["G","R","B","W"]}` → `"GRBW"`), or `null` for the IC default.
 */
export function colorOrderText(order: ColorOrderJson | null): string | null {
  if (order === null) return null;
  if (typeof order === 'string') return order.toUpperCase();
  return order.Custom.map((e) => (typeof e === 'string' ? (EMITTER_LETTERS[e] ?? e) : '?')).join('');
}

/** The IC database entries the port inspector offers (`crates/lux-ic/data/ics.json`). */
export interface IcInfo {
  readonly id: string;
  readonly name: string;
  readonly channels: 3 | 4;
  readonly defaultOrder: string;
}

export const KNOWN_ICS: readonly IcInfo[] = [
  { id: 'ws2811', name: 'WS2811', channels: 3, defaultOrder: 'RGB' },
  { id: 'ws2812b', name: 'WS2812B', channels: 3, defaultOrder: 'GRB' },
  { id: 'sk6812_rgbw', name: 'SK6812 RGBW', channels: 4, defaultOrder: 'GRBW' },
  { id: 'generic_rgb8', name: 'Generic RGB (8-bit)', channels: 3, defaultOrder: 'RGB' },
  { id: 'generic_rgbw8', name: 'Generic RGBW (8-bit)', channels: 4, defaultOrder: 'RGBW' },
];

/** The IC entry for a port's `ic`, if LuxGraph knows it. */
export function icInfo(ic: string | null): IcInfo | null {
  if (ic === null) return null;
  const key = ic.trim().toLowerCase();
  return KNOWN_ICS.find((i) => i.id === key) ?? null;
}

/** The effective wire order of a port: its override, else its IC's default, else RGB. */
export function effectiveOrder(port: Port): string {
  return colorOrderText(port.color_order) ?? icInfo(port.ic)?.defaultOrder ?? 'RGB';
}

/** Colour channels per pixel on a port (4 for RGBW ICs or a 4-letter order, else 3). */
export function portChannels(port: Port): 3 | 4 {
  const order = colorOrderText(port.color_order);
  if (order !== null) return order.length >= 4 ? 4 : 3;
  return icInfo(port.ic)?.channels ?? 3;
}

/** The colour orders the port inspector offers for a 3- or 4-channel IC. */
export function colorOrderChoices(
  channels: 3 | 4,
): readonly { readonly value: string; readonly json: ColorOrderJson }[] {
  const rgb = ['Rgb', 'Rbg', 'Grb', 'Gbr', 'Brg', 'Bgr'];
  if (channels === 3) return rgb.map((o) => ({ value: o.toUpperCase(), json: o }));
  const out: { value: string; json: ColorOrderJson }[] = [];
  for (const p of permutations(['R', 'G', 'B', 'W'])) out.push({ value: p.join(''), json: { Custom: p } });
  return out;
}

function permutations<T>(xs: readonly T[]): T[][] {
  if (xs.length <= 1) return [xs.slice()];
  const out: T[][] = [];
  xs.forEach((x, i) => {
    for (const rest of permutations([...xs.slice(0, i), ...xs.slice(i + 1)])) out.push([x, ...rest]);
  });
  return out;
}

// ------------------------------------------------------------------ controllers

export type ControllerProtocol = 'artnet' | 'sacn' | 'ddp' | 'virtual' | 'unknown';

function rec(v: Json | undefined): Readonly<Record<string, Json>> | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Readonly<Record<string, Json>>) : null;
}

/** The protocol of a controller's `output.protocol.type`. */
export function controllerProtocol(c: Controller): ControllerProtocol {
  if (c.transport === 'Virtual') return 'virtual';
  const type = rec(rec(c.output)?.['protocol'] ?? null)?.['type'];
  return typeof type === 'string' ? (PROTOCOL_TYPES[type] ?? 'unknown') : 'unknown';
}

const PROTOCOL_TYPES: Readonly<Record<string, ControllerProtocol>> = { ArtNet: 'artnet', Sacn: 'sacn', Ddp: 'ddp' };

export const PROTOCOL_LABELS: Readonly<Record<ControllerProtocol, string>> = {
  artnet: 'Art-Net',
  sacn: 'sACN',
  ddp: 'DDP',
  virtual: 'Virtual',
  unknown: 'Unknown protocol',
};

/** Universe-based protocols have a `layout` (`UniverseLayout`); DDP is a byte stream. */
export function hasUniverses(c: Controller): boolean {
  const p = controllerProtocol(c);
  return p === 'artnet' || p === 'sacn';
}

export interface UniverseLayoutView {
  readonly channelsPerUniverse: number;
  readonly splitPixels: boolean;
  readonly rgbPixelsPerUniverse: number | null;
  readonly rgbwPixelsPerUniverse: number | null;
  readonly portAlignment: 'new_universe' | 'continue';
}

/** `output.protocol.layout` with the serde defaults (04 `UniverseLayout`), or null for byte streams. */
export function universeLayout(c: Controller): UniverseLayoutView | null {
  if (!hasUniverses(c)) return null;
  const l = rec(rec(rec(c.output)?.['protocol'] ?? null)?.['layout'] ?? null) ?? {};
  const n = (k: string): number | null => {
    const v = l[k];
    return typeof v === 'number' && Number.isFinite(v) ? v : null;
  };
  return {
    channelsPerUniverse: n('channels_per_universe') ?? 512,
    splitPixels: l['split_pixels'] === true,
    rgbPixelsPerUniverse: n('rgb_pixels_per_universe'),
    rgbwPixelsPerUniverse: n('rgbw_pixels_per_universe'),
    portAlignment: l['port_alignment'] === 'continue' ? 'continue' : 'new_universe',
  };
}

/** `ip:port` or "Virtual" for the devices list. */
export function controllerEndpoint(c: Controller): string {
  if (c.transport === 'Virtual') return 'Virtual';
  const { ip, port } = c.transport.Udp;
  return port === null ? ip : `${ip}:${String(port)}`;
}

/** Controllers in `controller_order` (then unlisted ones by id, like the engine). */
export function orderedControllers(doc: StageDoc): readonly Controller[] {
  const seen = new Set<string>();
  const out: Controller[] = [];
  for (const id of doc.controller_order) {
    const c = doc.controllers[id];
    if (c !== undefined && !seen.has(id)) {
      seen.add(id);
      out.push(c);
    }
  }
  for (const id of Object.keys(doc.controllers).sort())
    if (!seen.has(id)) {
      const c = doc.controllers[id];
      if (c !== undefined) out.push(c);
    }
  return out;
}

// ------------------------------------------------------------------ strips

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
      /** Index into the 24 content swatches (stable per prop: its emitter-order position). */
      readonly swatch: number;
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
  /** Address of the port's first / last pixel (`patch.summary`). */
  readonly first: AddrPartInfo | null;
  readonly last: AddrPartInfo | null;
}

export interface ControllerPatchModel {
  readonly controller: Controller;
  readonly health: DeviceHealthInfo | null;
  readonly strips: readonly PortStripModel[];
  readonly summary: ControllerSummaryInfo | null;
}

/** Number of swatches a segment's `swatch` indexes. */
export const SWATCH_COUNT = 24;

/** Nodes of string `s` of a model (`strings` node-count splits, else an even split, remainder last). */
export function stringNodeCount(model: PropModel, s: number): number {
  const total = modelNodeCount(model) ?? 0;
  if (
    (model.type === 'Polyline' || model.type === 'CustomGrid' || model.type === 'PointCloud') &&
    model.strings.length > 0
  )
    return model.strings[s] ?? 0;
  const n = modelStrings(model);
  if (s < 0 || s >= n) return 0;
  const each = Math.floor(total / n);
  return s === n - 1 ? total - each * (n - 1) : each;
}

function runNodes(doc: StageDoc, run: PortRun): number {
  if ('Gap' in run) return run.Gap.nodes;
  const r = run.String;
  if (r.nodes !== null) return Math.max(0, r.nodes.end - r.nodes.start);
  if (!('Prop' in r.emitter)) return 0;
  const prop = doc.props[r.emitter.Prop];
  return prop === undefined ? 0 : stringNodeCount(prop.model, r.string);
}

function swatchIndex(doc: StageDoc, prop: EntityId): number {
  const pos = doc.emitter_order.findIndex((e) => 'Prop' in e && e.Prop === prop);
  if (pos >= 0) return pos % SWATCH_COUNT;
  let h = 0;
  for (const ch of prop) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
  return h % SWATCH_COUNT;
}

export function portStrip(
  doc: StageDoc,
  controller: Controller,
  port: Port,
  summary: ControllerSummaryInfo | null,
): PortStripModel {
  const ps: PortSummaryInfo | undefined = summary?.ports.find((p) => p.port === port.index);
  const byIndex = new Map<number, RunSummaryInfo>();
  for (const r of ps?.runs ?? []) byIndex.set(r.index, r);
  const segments: StripSegment[] = [];
  if (port.null_pixels_start > 0) segments.push({ kind: 'null', nodes: port.null_pixels_start, at: 'start' });
  port.runs.forEach((run, i) => {
    const range = byIndex.get(i) ?? null;
    if ('Gap' in run) {
      segments.push({ kind: 'gap', run: i, nodes: range?.nodes ?? run.Gap.nodes });
      return;
    }
    const r = run.String;
    const propId = 'Prop' in r.emitter ? r.emitter.Prop : r.emitter.Fixture;
    const prop = 'Prop' in r.emitter ? doc.props[r.emitter.Prop] : undefined;
    segments.push({
      kind: 'run',
      run: i,
      prop: propId,
      propName: range?.prop_name ?? prop?.name ?? 'Missing prop',
      string: r.string,
      nodes: range?.nodes ?? runNodes(doc, run),
      start: r.start ?? { kind: 'auto' },
      range,
      status: range?.status ?? (controller.enabled ? (r.mirror ? 'duplicate' : 'ok') : 'disabled'),
      mirror: r.mirror,
      swatch: swatchIndex(doc, propId),
    });
  });
  if (port.null_pixels_end > 0) segments.push({ kind: 'null', nodes: port.null_pixels_end, at: 'end' });
  const totalNodes = segments.reduce((n, s) => n + s.nodes, 0);
  const capacity = port.max_pixels;
  return {
    controller: controller.id,
    port: port.index,
    label: portLabel(port.index),
    segments,
    totalNodes,
    capacity,
    overflow: capacity === null ? 0 : Math.max(0, totalNodes - capacity),
    nearCapacity: capacity !== null && capacity > 0 && totalNodes >= 0.9 * capacity,
    first: ps?.first ?? null,
    last: ps?.last ?? null,
  };
}

export function controllerPatchModels(
  doc: StageDoc,
  summary: readonly ControllerSummaryInfo[],
  health: ReadonlyMap<string, DeviceHealthInfo>,
): readonly ControllerPatchModel[] {
  const byId = new Map(summary.map((s) => [s.controller, s]));
  return orderedControllers(doc).map((controller) => {
    const s = byId.get(controller.id) ?? null;
    return {
      controller,
      health: health.get(controller.id) ?? null,
      strips: controller.ports.map((p) => portStrip(doc, controller, p, s)),
      summary: s,
    };
  });
}

// ------------------------------------------------------------------ universe map

/** One row of the universe map (07 §11.4). */
export interface UniverseRow {
  readonly controller: EntityId;
  readonly universe: number;
  readonly used: number;
  readonly spans: readonly UniverseSpanInfo[];
  readonly conflicts: number;
}

export function universeRows(summary: ControllerSummaryInfo): readonly UniverseRow[] {
  return [...summary.universe_use]
    .sort((a, b) => a.universe - b.universe)
    .map((u) => {
      const spans = [...(u.spans ?? [])].sort((a, b) => a.first_channel - b.first_channel);
      return {
        controller: summary.controller,
        universe: u.universe,
        used: u.channels,
        spans,
        conflicts: spans.filter((s) => s.conflict).length,
      };
    });
}

// ------------------------------------------------------------------ readouts

/** The address part of a readout: "U3 ch 409–411" (+ the second part of a split pixel) or "byte 1,231". */
export function addressText(addr: PixelAddrInfo): string {
  if (addr.parts.length > 0) return addr.parts.map(formatPart).join(' + ');
  if (addr.byte !== null && addr.byte !== undefined) return formatByte(addr.byte);
  return 'no address';
}

/**
 * The click-to-address readout (09 C.4), e.g. "Garage matrix · pixel 137 of 512 ·
 * column 9, row 5 → Falcon F16 · port 3 · U3 ch 409–411 · wire order G R B".
 * Port-native outputs read "port 3 · byte 1,230".
 */
export function addressReadout(
  addr: PixelAddrInfo,
  context: { readonly propPixels: number; readonly nativeXy: readonly [number, number] | null },
): string {
  const left: string[] = [addr.prop_name ?? 'Unnamed prop'];
  if (addr.prop_node !== null && addr.prop_node !== undefined) {
    left.push(
      context.propPixels > 0
        ? `pixel ${grouped(addr.prop_node + 1)} of ${grouped(context.propPixels)}`
        : `pixel ${grouped(addr.prop_node + 1)}`,
    );
  }
  if (context.nativeXy !== null)
    left.push(`column ${String(context.nativeXy[0] + 1)}, row ${String(context.nativeXy[1] + 1)}`);
  const right = [
    addr.controller_name,
    `port ${String(addr.port + 1)}`,
    addressText(addr),
    `wire order ${spacedOrder(addr.order)}`,
  ];
  return `${left.join(' · ')} → ${right.join(' · ')}`;
}

/**
 * Find-address result text: "Garage matrix · pixel 137 · component G (wire order G R B)
 * · Falcon F16 port 3", or "Nothing is patched at this address". `propNode` is the pixel's
 * node within its prop (from `patch.lookup`), when known.
 */
export function findReadout(result: PatchFindResult, doc: StageDoc, propNode: number | null = null): string {
  if (result.unused) return 'Nothing is patched at this address';
  const prop = result.prop === null || result.prop === undefined ? undefined : doc.props[result.prop];
  const parts: string[] = [prop?.name ?? 'Unnamed prop'];
  if (propNode !== null) parts.push(`pixel ${grouped(propNode + 1)}`);
  else if (result.pixel !== null && result.pixel !== undefined) parts.push(`table pixel ${grouped(result.pixel)}`);
  if (result.component !== null && result.component !== undefined)
    parts.push(
      result.wire_order === null || result.wire_order === undefined
        ? `component ${result.component}`
        : `component ${result.component} (wire order ${spacedOrder(result.wire_order)})`,
    );
  const ctl =
    result.controller === null || result.controller === undefined ? undefined : doc.controllers[result.controller];
  if (ctl !== undefined)
    parts.push(
      result.port === null || result.port === undefined ? ctl.name : `${ctl.name} port ${String(result.port + 1)}`,
    );
  return parts.join(' · ');
}

/** A parsed find-address query. */
export type FindQuery =
  | { readonly kind: 'universe'; readonly universe: number; readonly channel: number }
  | { readonly kind: 'byte'; readonly controller: string; readonly byte: number };

/**
 * Parses what a person types into the find-address field: `U12.301`, `12.301`,
 * `12/301`, `12 301` (universe + 1-based channel), or `byte 1231` / `b1231` (a 1-based
 * stream byte of the selected byte-stream controller). Returns an error text otherwise.
 */
export function parseFindQuery(
  text: string,
  byteController: string | null,
): { readonly ok: true; readonly query: FindQuery } | { readonly ok: false; readonly error: string } {
  const t = text.trim().toLowerCase().replace(/,/g, '');
  const byte = /^(?:byte|b)\s*(\d+)$/.exec(t);
  if (byte !== null) {
    if (byteController === null) return { ok: false, error: 'Select a DDP controller to find a byte.' };
    const n = Number(byte[1]);
    if (!Number.isSafeInteger(n) || n < 1) return { ok: false, error: 'Bytes count from 1.' };
    return { ok: true, query: { kind: 'byte', controller: byteController, byte: n - 1 } };
  }
  const uc = /^(?:u\s*)?(\d+)\s*[.:/\s]\s*(\d+)$/.exec(t);
  if (uc === null) return { ok: false, error: 'Type a universe and channel (U12.301) or a byte (byte 1231).' };
  const universe = Number(uc[1]);
  const channel = Number(uc[2]);
  if (!Number.isSafeInteger(universe) || universe < 0 || universe > 63_999)
    return { ok: false, error: 'Universes run from 0 to 63999.' };
  if (!Number.isSafeInteger(channel) || channel < 1 || channel > 512)
    return { ok: false, error: 'Channels run from 1 to 512.' };
  return { ok: true, query: { kind: 'universe', universe, channel } };
}

// ------------------------------------------------------------------ installer sheet

/** One row of the installer sheet (09 C.4): what the person on the ladder needs. */
export interface InstallerRow {
  /** Port number as printed on the controller (1-based). */
  readonly port: number;
  /** Run position on the port (1-based). */
  readonly run: number;
  readonly prop: string;
  /** String number (1-based), `null` for gaps. */
  readonly string: number | null;
  readonly pixels: number;
  readonly startAddress: string;
  readonly endAddress: string;
  readonly ic: string;
  readonly colorOrder: string;
  readonly nullPixels: string;
  readonly notes: string;
}

/** Start address of a range, or with `end` the last channel of its last node (`channel + len − 1`). */
function rangeAddress(part: AddrPartInfo | null, byte: number | null, end = false): string {
  if (part !== null)
    return formatUniverseAddress(part.universe, end ? part.channel + Math.max(1, part.len) - 1 : part.channel);
  if (byte !== null) return formatByte(byte);
  return '—';
}

const STATUS_NOTES: Readonly<Record<RunStatus, string>> = {
  ok: '',
  overlaps: 'Overlaps an earlier run: not sent',
  truncated: 'Truncated: fewer pixels are sent than wired',
  duplicate: 'Mirror copy of an earlier run',
  disabled: 'Not sent: controller disabled or prop has no pixels',
};

export function installerRows(
  doc: StageDoc,
  controller: EntityId,
  summary: ControllerSummaryInfo,
): readonly InstallerRow[] {
  const c = doc.controllers[controller];
  if (c === undefined) return [];
  const rows: InstallerRow[] = [];
  for (const port of c.ports) {
    const strip = portStrip(doc, c, port, summary);
    const ic = icInfo(port.ic)?.name ?? port.ic ?? 'Not set';
    const order = spacedOrder(effectiveOrder(port));
    const nulls = `${String(port.null_pixels_start)} / ${String(port.null_pixels_end)}`;
    const fuse = rec(port.output)?.['max_current_a'];
    const power = typeof fuse === 'number' ? `Fuse ${String(fuse)} A` : '';
    for (const seg of strip.segments) {
      if (seg.kind === 'null') continue;
      const range = seg.kind === 'run' ? seg.range : null;
      const notes: string[] = [];
      if (seg.kind === 'run') {
        if (seg.start.kind === 'pin')
          notes.push(`Pinned at ${formatUniverseAddress(seg.start.universe, seg.start.channel)}`);
        const s = STATUS_NOTES[seg.status];
        if (s !== '') notes.push(s);
      } else notes.push('Dark gap pixels');
      if (power !== '' && rows.every((r) => r.port !== port.index + 1)) notes.push(power);
      rows.push({
        port: port.index + 1,
        run: seg.run + 1,
        prop: seg.kind === 'run' ? seg.propName : '(gap)',
        string: seg.kind === 'run' ? seg.string + 1 : null,
        pixels: seg.nodes,
        startAddress: range === null ? '—' : rangeAddress(range.first, range.byte_first),
        endAddress: range === null ? '—' : rangeAddress(range.last, range.byte_last, true),
        ic,
        colorOrder: order,
        nullPixels: nulls,
        notes: notes.join('; '),
      });
    }
  }
  return rows;
}

export const INSTALLER_COLUMNS: readonly { readonly key: keyof InstallerRow; readonly label: string }[] = [
  { key: 'port', label: 'Port' },
  { key: 'run', label: 'Run' },
  { key: 'prop', label: 'Prop' },
  { key: 'string', label: 'String' },
  { key: 'pixels', label: 'Pixels' },
  { key: 'startAddress', label: 'Start' },
  { key: 'endAddress', label: 'End' },
  { key: 'ic', label: 'IC' },
  { key: 'colorOrder', label: 'Colour order' },
  { key: 'nullPixels', label: 'Null pixels (start / end)' },
  { key: 'notes', label: 'Notes' },
];

function csvField(v: string | number | null): string {
  let s = v === null ? '' : String(v);
  // Spreadsheet formula injection: text that starts like a formula is kept as text.
  if (typeof v === 'string' && /^[=+\-@\t\r]/.test(s)) s = `'${s}`;
  return `"${s.replace(/"/g, '""')}"`;
}

/** RFC 4180 CSV of an installer sheet (CRLF line ends, quoted fields). */
export function installerCsv(rows: readonly InstallerRow[]): string {
  const lines = [INSTALLER_COLUMNS.map((c) => csvField(c.label)).join(',')];
  for (const r of rows) lines.push(INSTALLER_COLUMNS.map((c) => csvField(r[c.key])).join(','));
  return `${lines.join('\r\n')}\r\n`;
}

// ------------------------------------------------------------------ colour-order wizard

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

const SEEN_LETTER: Readonly<Record<SeenColor, string | null>> = {
  red: 'R',
  green: 'G',
  blue: 'B',
  white: 'W',
  nothing: null,
};

const SEEN_NAME: Readonly<Record<SeenColor, string>> = {
  red: 'red',
  green: 'green',
  blue: 'blue',
  white: 'white',
  nothing: 'nothing',
};

/**
 * The wire order the answers describe, or why they do not form one (the
 * `lux_output::color_order::order_from_answers` rules: every byte lit, each
 * colour once, white only on 4-channel pixels).
 */
export function orderFromAnswers(
  answers: readonly SeenColor[],
  bytes: number,
): { readonly ok: true; readonly order: string } | { readonly ok: false; readonly reason: string } {
  if (answers.length !== bytes)
    return { ok: false, reason: `Expected ${String(bytes)} answers, got ${String(answers.length)}.` };
  const letters: string[] = [];
  for (let k = 0; k < answers.length; k += 1) {
    const a = answers[k] ?? 'nothing';
    const l = SEEN_LETTER[a];
    if (l === null)
      return {
        ok: false,
        reason: `Nothing lit for channel ${String(k + 1)}: check power and data on the first pixel, then try again.`,
      };
    if (l === 'W' && bytes < 4)
      return {
        ok: false,
        reason: `Channel ${String(k + 1)} looked white, but these pixels have three colour channels. Try again.`,
      };
    if (letters.includes(l))
      return {
        ok: false,
        reason: `You saw ${SEEN_NAME[a]} twice; each colour appears exactly once. Try again.`,
      };
    letters.push(l);
  }
  return { ok: true, order: letters.join('') };
}

export function colorOrderWizard(state: ColorOrderWizardState, event: ColorOrderWizardEvent): ColorOrderWizardState {
  switch (event.t) {
    case 'cancel':
      return { step: 'idle' };
    case 'start':
      return { step: 'asking', byte: 0, bytes: event.bytes, answers: [] };
    case 'restart': {
      const bytes =
        state.step === 'asking'
          ? state.bytes
          : state.step === 'invalid' || state.step === 'ready'
            ? state.answers.length
            : state.step === 'applied'
              ? state.order.length
              : 0;
      return bytes === 3 || bytes === 4 ? { step: 'asking', byte: 0, bytes, answers: [] } : state;
    }
    case 'answer': {
      if (state.step !== 'asking') return state;
      const answers = [...state.answers, event.seen];
      if (answers.length < state.bytes) return { ...state, byte: state.byte + 1, answers };
      const r = orderFromAnswers(answers, state.bytes);
      return r.ok ? { step: 'ready', answers, order: r.order } : { step: 'invalid', answers, reason: r.reason };
    }
    case 'applied':
      return state.step === 'ready' ? { step: 'applied', order: state.order } : state;
  }
}
