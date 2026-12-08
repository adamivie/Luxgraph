/**
 * Patch support for the MockEngine (owner: patch agent): the 09 C.2 address
 * model (auto/pinned starts, `port_alignment`, `split_pixels`, 170/128 pixels
 * per universe, DDP byte streams), the R18 queries (`patch.lookup`,
 * `patch.find`, `patch.summary {detail}`), the 09 C.5 guardrails S0806–S0809
 * with their one-click fixes, the M1e/M1c overlays (`output.test_pattern` with
 * prop targets, `output.identify`, `output.wire_byte`) and the colour-order
 * apply, plus the expansion of the patch `StageCommand`s into document sets.
 *
 * It follows the engine's semantics (`lux-output` `compile_output_plan` /
 * `AddressMap`, `lux-engine` `patch_service.rs`) closely enough for the
 * Output-mode editors and the e2e scenarios; the engine's own golden tables
 * remain the reference.
 */

import {
  type ActiveOverlay,
  type AddrPartInfo,
  type ControllerSummaryInfo,
  type GuardrailInfo,
  type PatchFindResult,
  type PatchGuardrailsResult,
  type PatchLookupResult,
  type PatchSummaryResult,
  type PixelAddrInfo,
  type PortSummaryInfo,
  type RunStatus,
  type RunSummaryInfo,
  type SeenColor,
  type TestPattern,
  type UniverseSpanInfo,
} from '../../src/gen/proto';
import { type Json } from '../../src/model/json';
import { newUlid } from '../../src/model/ulid';
import { orderFromAnswers, portChannels, stringNodeCount, universeLayout } from '../../src/model/patch/view';
import { type Controller, type PortRun, type StartAddress } from '../../src/model/stage/doc';
import { modelNodeCount } from '../../src/model/stage/models';
import { effectiveEmitterOrder, readStage } from '../../src/model/stage/read';

import { type StageSet } from './mockStage';

type Rec = Record<string, unknown>;

function isRec(v: unknown): v is Rec {
  return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function esc(id: string): string {
  return id.replace(/~/g, '~0').replace(/\//g, '~1');
}

/** A failure the MockEngine turns into a JSON-RPC error. */
export class PatchError extends Error {
  readonly kind: 'InvalidParams' | 'NotFound';
  readonly what: string;
  constructor(kind: 'InvalidParams' | 'NotFound', message: string, what = '') {
    super(message);
    this.kind = kind;
    this.what = what;
  }
}

function stageOf(doc: unknown): Rec {
  const s = isRec(doc) ? doc['stage'] : undefined;
  return isRec(s) ? s : {};
}

// ------------------------------------------------------------------ patch commands

function rawPorts(doc: unknown, controller: string): Rec[] {
  const c = isRec(stageOf(doc)['controllers']) ? (stageOf(doc)['controllers'] as Rec)[controller] : undefined;
  if (!isRec(c)) throw new Error(`no controller ${controller}`);
  return Array.isArray(c['ports']) ? (c['ports'] as unknown[]).map((p) => (isRec(p) ? p : {})) : [];
}

function portPos(doc: unknown, controller: string, port: number): number {
  const pos = rawPorts(doc, controller).findIndex((p, i) => (typeof p['index'] === 'number' ? p['index'] : i) === port);
  if (pos < 0) throw new Error(`no port ${String(port)} on controller ${controller}`);
  return pos;
}

function runsOf(doc: unknown, controller: string, pos: number): unknown[] {
  const p = rawPorts(doc, controller)[pos];
  return Array.isArray(p?.['runs']) ? [...(p['runs'] as unknown[])] : [];
}

function runsPath(controller: string, pos: number): string {
  return `/stage/controllers/${esc(controller)}/ports/${String(pos)}/runs`;
}

interface RunRefJson {
  readonly controller: string;
  readonly port: number;
  readonly index: number;
}

function runRef(v: unknown): RunRefJson {
  if (
    !isRec(v) ||
    typeof v['controller'] !== 'string' ||
    typeof v['port'] !== 'number' ||
    typeof v['index'] !== 'number'
  )
    throw new Error('malformed run reference');
  return { controller: v['controller'], port: v['port'], index: v['index'] };
}

function controllersOf(doc: unknown): Rec {
  const c = stageOf(doc)['controllers'];
  return isRec(c) ? c : {};
}

const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
const IPV4 = /^(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}$/;
const PROTOCOL_TYPES = new Set(['ArtNet', 'Sacn', 'Ddp']);

/**
 * `add_controller` like `lux-commands` (M1c-C1 §3.10): a client ULID or a generated one,
 * a UDP transport with an IP address (the engine's `IpAddr`), a known protocol type, ports
 * with distinct numbers; appended to `controller_order` at `index` when given.
 */
function addController(doc: unknown, cmd: Rec): StageSet[] {
  const c = isRec(cmd['controller']) ? cmd['controller'] : {};
  const raw = c['id'];
  const id = raw === undefined ? newUlid() : typeof raw === 'string' ? raw : JSON.stringify(raw);
  if (!ULID.test(id))
    throw new Error(`type mismatch at /stage/controllers/id: invalid ULID ${JSON.stringify(c['id'])}`);
  if (id in controllersOf(doc)) throw new Error(`controller ${id} already exists`);
  if (typeof c['name'] !== 'string' || c['name'].trim() === '') throw new Error('a controller needs a name');
  const transport = c['transport'];
  if (transport !== 'Virtual') {
    const udp = isRec(transport) && isRec(transport['Udp']) ? transport['Udp'] : null;
    if (udp === null || typeof udp['ip'] !== 'string' || !IPV4.test(udp['ip']))
      throw new Error(`type mismatch at /stage/controllers/${id}/transport: invalid IP address`);
  }
  const protocol = isRec(c['output']) && isRec(c['output']['protocol']) ? c['output']['protocol']['type'] : undefined;
  if (typeof protocol !== 'string' || !PROTOCOL_TYPES.has(protocol))
    throw new Error(`type mismatch at /stage/controllers/${id}/output/protocol: unknown protocol`);
  const entity: Rec = { ports: [], enabled: true, tags: [], ...c, id };
  const sets: StageSet[] = [{ path: `/stage/controllers/${esc(id)}`, value: entity as Json }];
  const index = cmd['index'];
  if (typeof index === 'number') {
    const order = stageOf(doc)['controller_order'];
    const list = Array.isArray(order) ? [...(order as Json[])] : [];
    if (!Number.isInteger(index) || index < 0 || index > list.length)
      throw new Error(`index ${String(index)} is out of range (0..=${String(list.length)})`);
    list.splice(index, 0, id);
    sets.push({ path: '/stage/controller_order', value: list });
  }
  return sets;
}

/**
 * Expands the patch `StageCommand`s (`patch_run`, `unpatch_run`, `move_run`,
 * `set_start_address`, `set_ports`, `add_controller`, `remove_controller`); `null` for
 * other ops. Throws a message for
 * invalid ones (the engine's `ValidationFailed`).
 */
export function expandPatchCommand(doc: unknown, cmd: unknown): StageSet[] | null {
  if (!isRec(cmd)) return null;
  switch (cmd['op']) {
    case 'patch_run': {
      const c = String(cmd['controller']);
      const pos = portPos(doc, c, Number(cmd['port']));
      const runs = runsOf(doc, c, pos);
      const index = Number(cmd['index']);
      if (!Number.isInteger(index) || index < 0 || index > runs.length)
        throw new Error(`run index ${String(index)} is out of range (0..=${String(runs.length)})`);
      // Like the engine (`decode_entity`): the run must be in its stored form, where an Auto
      // start is omitted (`skip_serializing_if = "StartAddress::is_auto"`).
      const str = isRec(cmd['run']) ? cmd['run']['String'] : undefined;
      if (isRec(str) && isRec(str['start']) && str['start']['kind'] === 'auto')
        throw new Error(
          `type mismatch at ${runsPath(c, pos)}/${String(index)}: the payload has members or a shape the schema does not have`,
        );
      runs.splice(index, 0, cmd['run']);
      return [{ path: runsPath(c, pos), value: runs as Json }];
    }
    case 'unpatch_run': {
      const c = String(cmd['controller']);
      const pos = portPos(doc, c, Number(cmd['port']));
      const runs = runsOf(doc, c, pos);
      const index = Number(cmd['index']);
      if (!Number.isInteger(index) || index < 0 || index >= runs.length)
        throw new Error(`run index ${String(index)} is out of range`);
      runs.splice(index, 1);
      return [{ path: runsPath(c, pos), value: runs as Json }];
    }
    case 'move_run': {
      const from = runRef(cmd['from']);
      const to = runRef(cmd['to']);
      const fromPos = portPos(doc, from.controller, from.port);
      const toPos = portPos(doc, to.controller, to.port);
      const src = runsOf(doc, from.controller, fromPos);
      if (from.index < 0 || from.index >= src.length) throw new Error('move_run: source run out of range');
      const [moved] = src.splice(from.index, 1);
      const same = from.controller === to.controller && fromPos === toPos;
      const dst = same ? src : runsOf(doc, to.controller, toPos);
      if (to.index < 0 || to.index > dst.length) throw new Error('move_run: target index out of range');
      dst.splice(to.index, 0, moved);
      const out: StageSet[] = [{ path: runsPath(from.controller, fromPos), value: src as Json }];
      if (!same) out.push({ path: runsPath(to.controller, toPos), value: dst as Json });
      return out;
    }
    case 'set_start_address': {
      const r = runRef(cmd['run']);
      const pos = portPos(doc, r.controller, r.port);
      const runs = runsOf(doc, r.controller, pos);
      const run = runs[r.index];
      if (!isRec(run)) throw new Error('set_start_address: run out of range');
      if (!isRec(run['String'])) throw new Error('a gap run has no start address');
      const start = cmd['start'];
      if (isRec(start) && start['kind'] === 'pin') {
        const ch = Number(start['channel']);
        if (!(ch >= 1 && ch <= 512)) throw new Error(`pinned channel ${String(ch)} is outside 1..=512`);
      }
      runs[r.index] = { String: { ...run['String'], start } };
      return [{ path: runsPath(r.controller, pos), value: runs as Json }];
    }
    case 'set_ports': {
      const c = String(cmd['controller']);
      if (!isRec(controllersOf(doc)[c])) throw new Error(`no controller ${c}`);
      const ports = Array.isArray(cmd['ports']) ? cmd['ports'] : [];
      const seen = new Set<unknown>();
      ports.forEach((port, i) => {
        const index = isRec(port) ? port['index'] : undefined;
        if (seen.has(index))
          throw new Error(
            `type mismatch at /stage/controllers/${c}/ports/${String(i)}/index: port number ${String(index)} is used twice`,
          );
        seen.add(index);
      });
      return [{ path: `/stage/controllers/${esc(c)}/ports`, value: ports as Json }];
    }
    case 'add_controller':
      return addController(doc, cmd);
    case 'remove_controller': {
      const c = String(cmd['controller']);
      if (!isRec(controllersOf(doc)[c])) throw new Error(`no controller ${c}`);
      const order = stageOf(doc)['controller_order'];
      return [
        { path: `/stage/controllers/${esc(c)}`, value: undefined },
        { path: '/stage/controller_order', value: (Array.isArray(order) ? order : []).filter((x) => x !== c) as Json },
      ];
    }
    default:
      return null;
  }
}

// ------------------------------------------------------------------ address map

interface Addr {
  readonly pixel: number;
  readonly prop: string;
  readonly propName: string;
  readonly propNode: number;
  readonly controller: string;
  readonly controllerName: string;
  readonly port: number;
  readonly node: number;
  readonly parts: AddrPartInfo[];
  readonly byte: number | null;
  readonly bpp: number;
  readonly order: string;
}

interface Claim {
  readonly first: number;
  readonly last: number;
  readonly span: UniverseSpanInfo;
  readonly run: string;
  readonly propName: string;
  /** Who claimed the channels (for the engine-format S0806 message). */
  readonly controller: string;
  readonly controllerName: string;
  readonly port: number;
  readonly runIndex: number;
  readonly universe: number;
}

/** A controller name as the engine prints it (Rust `{:?}` of a string). */
const quoted = (name: string): string => JSON.stringify(name);

/** `controller "Name" port P run R` with 1-based port and run numbers (lux-output messages). */
const runLabel = (controllerName: string, port: number, run: number): string =>
  `controller ${quoted(controllerName)} port ${String(port + 1)} run ${String(run + 1)}`;

export interface MockAddressMap {
  readonly byPixel: ReadonlyMap<number, Addr>;
  /** Every addressed pixel output, including mirror copies (find scans these). */
  readonly all: readonly Addr[];
  readonly summaries: readonly ControllerSummaryInfo[];
  readonly guardrails: readonly GuardrailInfo[];
  readonly propRanges: ReadonlyMap<string, { readonly first: number; readonly len: number }>;
}

const DEFAULT_ORDERS: Readonly<Record<string, string>> = {
  ws2811: 'RGB',
  ws2812b: 'GRB',
  sk6812_rgbw: 'GRBW',
  generic_rgb8: 'RGB',
  generic_rgbw8: 'RGBW',
};

function portOrder(port: Controller['ports'][number]): string {
  const o = port.color_order;
  if (typeof o === 'string') return o.toUpperCase();
  if (o !== null) return o.Custom.map((e) => (typeof e === 'string' ? e : '?')).join('');
  return DEFAULT_ORDERS[port.ic?.toLowerCase() ?? ''] ?? (portChannels(port) === 4 ? 'RGBW' : 'RGB');
}

function destOf(c: Controller): string {
  return c.transport === 'Virtual' ? `virtual:${c.id}` : c.transport.Udp.ip;
}

function runTarget(c: Controller, pos: number, run: number): string {
  return `/stage/controllers/${c.id}/ports/${String(pos)}/runs/${String(run)}`;
}

function setStart(c: string, port: number, index: number, start: StartAddress): Json {
  return { kind: 'stage', args: { op: 'set_start_address', run: { controller: c, port, index }, start } };
}

/** Builds the address map of the document (09 C.3) with summaries and guardrails. */
export function buildAddressMap(docJson: unknown): MockAddressMap {
  const { doc } = readStage(stageOf(docJson));
  // PixelTable: enabled props in the effective emitter order.
  const propRanges = new Map<string, { first: number; len: number }>();
  let cursorPx = 0;
  for (const e of effectiveEmitterOrder(doc)) {
    if (!('Prop' in e)) continue;
    const p = doc.props[e.Prop];
    if (!p?.enabled) continue;
    const len = modelNodeCount(p.model) ?? 0;
    propRanges.set(p.id, { first: cursorPx, len });
    cursorPx += len;
  }
  const byPixel = new Map<number, Addr>();
  const all: Addr[] = [];
  const summaries: ControllerSummaryInfo[] = [];
  const guardrails: GuardrailInfo[] = [];
  const claims = new Map<string, Claim[]>();
  let maxUniverse = 0;
  /**
   * "Move later run to next free universe" targets: one past the highest universe any
   * controller sends (lux-output `next_free_universe`), known only once every controller is
   * placed, so the pins are filled in after the loop.
   */
  const nextFreePins: { kind: 'pin'; universe: number; channel: number }[] = [];
  const nextFreePin = (): StartAddress => {
    const pin = { kind: 'pin' as const, universe: 0, channel: 1 };
    nextFreePins.push(pin);
    return pin;
  };
  const controllers = doc.controller_order
    .map((id) => doc.controllers[id])
    .filter((c): c is Controller => c !== undefined);
  for (const id of Object.keys(doc.controllers).sort())
    if (!doc.controller_order.includes(id)) {
      const c = doc.controllers[id];
      if (c !== undefined) controllers.push(c);
    }

  for (const c of controllers) {
    if (!c.enabled) continue;
    const layout = universeLayout(c);
    const universes = layout !== null;
    const ports: PortSummaryInfo[] = [];
    const spans = new Map<number, UniverseSpanInfo[]>();
    let u = 1;
    let ch = 1;
    let byte = 0;
    let used = false;
    let ctlMaxU = 0;
    c.ports.forEach((port, pos) => {
      const bpp = portChannels(port);
      const order = portOrder(port);
      const perU = bpp === 4 ? (layout?.rgbwPixelsPerUniverse ?? 128) : (layout?.rgbPixelsPerUniverse ?? 170);
      const split = layout?.splitPixels === true;
      const cap = layout?.splitPixels === true ? layout.channelsPerUniverse : perU * bpp;
      // Port start (09 C.2).
      if (universes) {
        if (typeof port.addressing === 'object' && 'Absolute' in port.addressing) {
          u = port.addressing.Absolute.universe;
          ch = port.addressing.Absolute.start_channel;
        } else if (used && layout.portAlignment === 'new_universe') {
          u = ctlMaxU + 1;
          ch = 1;
        }
      }
      const place = (): { parts: AddrPartInfo[]; byte: number | null } => {
        if (!universes) {
          const b = byte;
          byte += bpp;
          return { parts: [], byte: b };
        }
        if (!split && ch + bpp - 1 > cap) {
          u += 1;
          ch = 1;
        }
        const parts: AddrPartInfo[] = [];
        const first = Math.min(bpp, cap - ch + 1);
        parts.push({ universe: u, channel: ch, len: first, component0: 0 });
        ctlMaxU = Math.max(ctlMaxU, u);
        ch += first;
        if (first < bpp) {
          u += 1;
          ch = 1;
          parts.push({ universe: u, channel: 1, len: bpp - first, component0: first });
          ctlMaxU = Math.max(ctlMaxU, u);
          ch += bpp - first;
        }
        if (ch > cap) {
          u += 1;
          ch = 1;
        }
        return { parts, byte: null };
      };
      let node = 0;
      let outPixels = 0;
      let firstPart: AddrPartInfo | null = null;
      let lastPart: AddrPartInfo | null = null;
      for (let i = 0; i < port.null_pixels_start; i += 1) {
        place();
        node += 1;
      }
      const runs: RunSummaryInfo[] = [];
      const capacity = port.max_pixels;
      let totalNodes = port.null_pixels_start;
      port.runs.forEach((run: PortRun, ri) => {
        const startNode = node;
        if ('Gap' in run) {
          for (let i = 0; i < run.Gap.nodes; i += 1) {
            place();
            node += 1;
          }
          totalNodes += run.Gap.nodes;
          runs.push({
            index: ri,
            kind: 'gap',
            prop: null,
            prop_name: null,
            string: null,
            nodes: run.Gap.nodes,
            first: null,
            last: null,
            byte_first: null,
            byte_last: null,
            start: { kind: 'auto' },
            status: 'ok',
          });
          return;
        }
        const r = run.String;
        const start = r.start ?? { kind: 'auto' };
        const propId = 'Prop' in r.emitter ? r.emitter.Prop : '';
        const prop = doc.props[propId];
        const range = propRanges.get(propId);
        let lo = 0;
        for (let s = 0; s < r.string; s += 1) lo += prop === undefined ? 0 : stringNodeCount(prop.model, s);
        let count = prop === undefined ? 0 : stringNodeCount(prop.model, r.string);
        if (r.nodes !== null) {
          lo = r.nodes.start;
          count = Math.max(0, r.nodes.end - r.nodes.start);
        }
        const prevU = u;
        if (universes && start.kind === 'pin') {
          // S0807: more than MAX_PIN_GAP (8) unused universes before a pinned start.
          if (start.universe - prevU - 1 > 8 && used)
            guardrails.push({
              diagnostic: {
                severity: 'Warning',
                code: 'S0807',
                message: `${runLabel(c.name, port.index, ri)} is pinned at U${String(start.universe)}.${String(start.channel)}, leaving ${String(start.universe - prevU - 1)} unused universe(s) after U${String(prevU)}`,
                target: runTarget(c, pos, ri),
              },
              fixes: [{ label: 'Set to Auto', commands: [setStart(c.id, port.index, ri, { kind: 'auto' })] }],
            });
          u = start.universe;
          ch = start.channel;
        }
        const rangeOk = prop !== undefined && range !== undefined && prop.enabled;
        let status: RunStatus = rangeOk ? (r.mirror ? 'duplicate' : 'ok') : 'disabled';
        const addrs: Addr[] = [];
        let truncated = false;
        for (let k = 0; k < count; k += 1) {
          if (capacity !== null && node >= capacity) {
            truncated = true;
            break;
          }
          const placed = place();
          if (rangeOk) {
            const pixel = range.first + lo + k;
            addrs.push({
              pixel,
              prop: propId,
              propName: prop.name,
              propNode: lo + k,
              controller: c.id,
              controllerName: c.name,
              port: port.index,
              node,
              parts: placed.parts,
              byte: placed.byte,
              bpp,
              order,
            });
          }
          node += 1;
        }
        totalNodes += count;
        if (truncated && status === 'ok') status = 'truncated';
        // Overlap detection per receiver IP and universe (S0806).
        const runKey = `${c.id}/${String(port.index)}/${String(ri)}`;
        let overlapWith: Claim | null = null;
        let overlapAt: { universe: number; channel: number } | null = null;
        const runSpans: { universe: number; span: UniverseSpanInfo; first: number; last: number }[] = [];
        for (const a of addrs)
          for (const p of a.parts) {
            const prev = runSpans[runSpans.length - 1];
            if (prev?.universe === p.universe && prev.last + 1 === p.channel) {
              prev.last = p.channel + p.len - 1;
              prev.span.len += p.len;
            } else
              runSpans.push({
                universe: p.universe,
                first: p.channel,
                last: p.channel + p.len - 1,
                span: { first_channel: p.channel, len: p.len, prop: propId, first_pixel: a.pixel, conflict: false },
              });
          }
        for (const s of runSpans) {
          const key = `${destOf(c)}#${String(s.universe)}`;
          for (const cl of claims.get(key) ?? [])
            if (cl.run !== runKey && cl.first <= s.last && s.first <= cl.last) {
              if (overlapWith === null) {
                overlapWith = cl;
                overlapAt = { universe: s.universe, channel: Math.max(s.first, cl.first) };
              }
              cl.span.conflict = true;
              s.span.conflict = true;
            }
        }
        if (overlapWith !== null && status === 'ok') status = 'overlaps';
        for (const s of runSpans) {
          const key = `${destOf(c)}#${String(s.universe)}`;
          const list = claims.get(key) ?? [];
          list.push({
            first: s.first,
            last: s.last,
            span: s.span,
            run: runKey,
            propName: prop?.name ?? '',
            controller: c.id,
            controllerName: c.name,
            port: port.index,
            runIndex: ri,
            universe: s.universe,
          });
          claims.set(key, list);
          const us = spans.get(s.universe) ?? [];
          us.push(s.span);
          spans.set(s.universe, us);
        }
        if (overlapWith !== null) {
          const later = ri;
          const fixes = [
            {
              label: 'Set all to Auto',
              commands: c.ports.flatMap((pp) =>
                pp.runs.flatMap((rr, idx) =>
                  'String' in rr && rr.String.start?.kind === 'pin'
                    ? [setStart(c.id, pp.index, idx, { kind: 'auto' })]
                    : [],
                ),
              ),
            },
            {
              label: 'Move later run to next free universe',
              commands: [setStart(c.id, port.index, later, nextFreePin())],
            },
          ];
          guardrails.push({
            diagnostic: {
              severity: 'Error',
              code: 'S0806',
              message: `${runLabel(c.name, port.index, ri)} overlaps ${runLabel(overlapWith.controllerName, overlapWith.port, overlapWith.runIndex)}${
                overlapAt === null
                  ? ''
                  : ` in universe ${String(overlapAt.universe)} channel ${String(overlapAt.channel)}`
              }; ${overlapWith.controller === c.id ? 'the later run is not output' : 'both are sent to the same receiver'}`,
              target: runTarget(c, pos, ri),
            },
            fixes,
          });
        }
        const output = status === 'ok' || status === 'truncated' || status === 'duplicate';
        for (const a of addrs) {
          if (output) all.push(a);
          if ((status === 'ok' || status === 'truncated') && !byPixel.has(a.pixel)) byPixel.set(a.pixel, a);
        }
        if (output) {
          outPixels += addrs.length;
          firstPart ??= addrs[0]?.parts[0] ?? null;
          const lp = addrs[addrs.length - 1]?.parts;
          lastPart = lp?.[lp.length - 1] ?? lastPart;
        }
        // S0809: the run crosses 90 % of the port's capacity.
        if (capacity !== null && capacity > 0 && startNode < 0.9 * capacity && totalNodes >= 0.9 * capacity) {
          const free = c.ports.find((pp) => pp.index !== port.index && pp.runs.length === 0);
          guardrails.push({
            diagnostic: {
              severity: 'Warning',
              code: 'S0809',
              message: `${runLabel(c.name, port.index, ri)} reaches node ${String(totalNodes)} of the port limit ${String(capacity)} (warning at 90%)`,
              target: runTarget(c, pos, ri),
            },
            fixes:
              free === undefined
                ? []
                : [
                    {
                      label: 'Move to next free port',
                      commands: [
                        {
                          kind: 'stage',
                          args: {
                            op: 'move_run',
                            from: { controller: c.id, port: port.index, index: ri },
                            to: { controller: c.id, port: free.index, index: 0 },
                          },
                        },
                      ],
                    },
                  ],
          });
        }
        const fa = addrs[0];
        const la = addrs[addrs.length - 1];
        runs.push({
          index: ri,
          kind: 'string',
          prop: propId,
          prop_name: prop?.name ?? null,
          string: r.string,
          nodes: count,
          first: fa?.parts[0] ?? null,
          last: la === undefined ? null : (la.parts[la.parts.length - 1] ?? null),
          byte_first: fa?.byte ?? null,
          byte_last: la?.byte ?? null,
          start,
          status,
        });
      });
      for (let i = 0; i < port.null_pixels_end; i += 1) place();
      used = true;
      ports.push({ port: port.index, pixels: outPixels, first: firstPart, last: lastPart, runs });
    });
    maxUniverse = Math.max(maxUniverse, ctlMaxU);
    if (layout?.splitPixels === true && isRec(c.vendor) && c.vendor['split_pixels'] === false)
      guardrails.push({
        diagnostic: {
          severity: 'Error',
          code: 'S0808',
          message: `${c.name} cannot reassemble pixels split across universes.`,
          target: `/stage/controllers/${c.id}/output/protocol/layout/split_pixels`,
        },
        fixes: [
          {
            label: 'Turn off split',
            commands: [
              {
                kind: 'set',
                args: { path: `/stage/controllers/${esc(c.id)}/output/protocol/layout/split_pixels`, value: false },
              },
            ],
          },
        ],
      });
    const universeUse = [...spans.entries()]
      .sort((a, b) => a[0] - b[0])
      .map(([universe, list]) => ({
        universe,
        channels: list.reduce((n, s) => n + s.len, 0),
        spans: list.sort((a, b) => a.first_channel - b.first_channel),
      }));
    const pixels = ports.reduce((n, p) => n + p.pixels, 0);
    const us = universeUse.map((x) => x.universe);
    summaries.push({
      controller: c.id,
      name: c.name,
      universes: universes && us.length > 0 ? [Math.min(...us), Math.max(...us)] : null,
      pixels,
      channels: universes ? universeUse.reduce((n, x) => n + x.channels, 0) : byte,
      ports,
      universe_use: universeUse,
    });
  }
  for (const pin of nextFreePins) pin.universe = maxUniverse + 1;
  return { byPixel, all, summaries, guardrails, propRanges };
}

// ------------------------------------------------------------------ queries

function addrInfo(a: Addr): PixelAddrInfo {
  return {
    pixel: a.pixel,
    prop: a.prop,
    prop_name: a.propName,
    prop_node: a.propNode,
    controller: a.controller,
    controller_name: a.controllerName,
    port: a.port,
    node: a.node,
    parts: a.parts,
    byte: a.byte,
    bytes_per_px: a.bpp,
    order: a.order,
  };
}

function detailOff(s: ControllerSummaryInfo): ControllerSummaryInfo {
  return {
    ...s,
    ports: s.ports.map((p) => ({ port: p.port, pixels: p.pixels, first: p.first ?? null, last: p.last ?? null })),
    universe_use: s.universe_use.map((u) => ({ universe: u.universe, channels: u.channels })),
  };
}

/** The `patch.*` and overlay requests of one engine. */
export class MockPatchService {
  /** Emergency identifies (Output) and the one Render overlay. */
  private identifies: ActiveOverlay[] = [];
  private render: ActiveOverlay | null = null;

  overlays(): ActiveOverlay[] {
    return [...this.identifies, ...(this.render === null ? [] : [this.render])];
  }

  /** Blackout and panic clear every overlay. */
  clear(): void {
    this.identifies = [];
    this.render = null;
  }

  lookup(doc: unknown, epoch: number, p: Rec): PatchLookupResult {
    if (typeof p['pixel'] !== 'number') throw new PatchError('InvalidParams', 'missing field `pixel`');
    const a = buildAddressMap(doc).byPixel.get(p['pixel']);
    return a === undefined ? { epoch, addr: null } : { epoch, addr: addrInfo(a) };
  }

  find(doc: unknown, epoch: number, p: Rec): PatchFindResult {
    const map = buildAddressMap(doc);
    const controller = typeof p['controller'] === 'string' ? p['controller'] : null;
    if (controller !== null && !map.summaries.some((s) => s.controller === controller))
      throw new PatchError('NotFound', `output controller ${controller}`, 'output controller');
    let hit: { a: Addr; component: number } | null = null;
    if (controller !== null && typeof p['byte'] === 'number') {
      const b = p['byte'];
      const a = map.all.find(
        (x) => x.controller === controller && x.byte !== null && b >= x.byte && b < x.byte + x.bpp,
      );
      if (a !== undefined) hit = { a, component: b - (a.byte ?? 0) };
    } else if (typeof p['universe'] === 'number' && typeof p['channel'] === 'number') {
      const uu = p['universe'];
      const cc = p['channel'];
      for (const a of map.all) {
        if (controller !== null && a.controller !== controller) continue;
        const part = a.parts.find((x) => x.universe === uu && cc >= x.channel && cc < x.channel + x.len);
        if (part !== undefined) {
          hit = { a, component: part.component0 + (cc - part.channel) };
          break;
        }
      }
    } else throw new PatchError('InvalidParams', 'give `universe` and `channel`, or `controller` and `byte`');
    if (hit === null) return { epoch, unused: true };
    return {
      epoch,
      unused: false,
      pixel: hit.a.pixel,
      prop: hit.a.prop,
      controller: hit.a.controller,
      port: hit.a.port,
      component: hit.a.order[hit.component] ?? null,
      wire_order: hit.a.order,
    };
  }

  summary(doc: unknown, epoch: number, p: Rec): PatchSummaryResult {
    const map = buildAddressMap(doc);
    const controller = typeof p['controller'] === 'string' ? p['controller'] : null;
    let rows = map.summaries;
    if (controller !== null) {
      rows = rows.filter((s) => s.controller === controller);
      if (rows.length === 0) throw new PatchError('NotFound', `output controller ${controller}`, 'output controller');
    }
    return { epoch, controllers: p['detail'] === true ? [...rows] : rows.map(detailOff) };
  }

  guardrails(doc: unknown, epoch: number): PatchGuardrailsResult {
    return { epoch, guardrails: [...buildAddressMap(doc).guardrails] };
  }

  /** The commands and label of `patch.fix`. */
  fix(doc: unknown, p: Rec): { readonly label: string; readonly commands: readonly unknown[] } {
    const g = buildAddressMap(doc).guardrails.find(
      (x) => x.diagnostic.code === p['code'] && (p['target'] === undefined || x.diagnostic.target === p['target']),
    );
    if (g === undefined) throw new PatchError('NotFound', `guardrail ${String(p['code'])}`, 'guardrail');
    const fix = g.fixes[Number(p['fix'])];
    if (fix === undefined) throw new PatchError('NotFound', `guardrail fix ${String(p['fix'])}`, 'guardrail fix');
    return { label: `${g.diagnostic.code}: ${fix.label}`, commands: fix.commands };
  }

  private controllerOf(doc: unknown, id: unknown, port: unknown): Controller {
    const { doc: stage } = readStage(stageOf(doc));
    const c = typeof id === 'string' ? stage.controllers[id] : undefined;
    if (c === undefined) throw new PatchError('NotFound', `output controller ${String(id)}`, 'output controller');
    if (typeof port === 'number' && !c.ports.some((x) => x.index === port))
      throw new PatchError('NotFound', `port ${String(id)}/${String(port)}`, 'port');
    return c;
  }

  testPattern(doc: unknown, p: Rec): void {
    if (p['on'] === false) {
      if (this.render?.kind === 'test_pattern') this.render = null;
      return;
    }
    const pattern = p['pattern'];
    if (!isRec(pattern) || typeof pattern['kind'] !== 'string')
      throw new PatchError('InvalidParams', 'missing `pattern`');
    if (pattern['kind'] === 'full_white' && (typeof p['confirm'] !== 'string' || p['confirm'] === ''))
      throw new PatchError('InvalidParams', 'the full_white power test needs a `confirm` token');
    const target = isRec(p['target']) ? p['target'] : null;
    if (target !== null && typeof p['controller'] === 'string')
      throw new PatchError('InvalidParams', 'give `target` or `controller`, not both');
    if (typeof p['controller'] === 'string') this.controllerOf(doc, p['controller'], p['port']);
    if (target !== null) {
      const prop = String(target['prop']);
      if (!buildAddressMap(doc).all.some((a) => a.prop === prop))
        throw new PatchError('InvalidParams', 'the prop has no patched pixels');
    }
    this.render = {
      kind: 'test_pattern',
      controller: typeof p['controller'] === 'string' ? p['controller'] : null,
      port: typeof p['port'] === 'number' ? p['port'] : null,
      prop: target === null ? null : String(target['prop']),
      pattern: pattern as TestPattern,
    };
  }

  identify(doc: unknown, p: Rec): void {
    const on = p['on'] !== false;
    const target = isRec(p['target']) ? p['target'] : null;
    if (typeof p['controller'] === 'string') {
      const port = typeof p['port'] === 'number' ? p['port'] : null;
      if (on) this.controllerOf(doc, p['controller'], port);
      this.identifies = this.identifies.filter((e) => !(e.controller === p['controller'] && (e.port ?? null) === port));
      if (on) this.identifies.push({ kind: 'identify', controller: p['controller'], port, prop: null, pattern: null });
      return;
    }
    if (target !== null) {
      const prop = String(target['prop']);
      if (!on) {
        if (this.render?.kind === 'identify_prop' && this.render.prop === prop) this.render = null;
        return;
      }
      if (!buildAddressMap(doc).all.some((a) => a.prop === prop))
        throw new PatchError('InvalidParams', 'the prop has no patched pixels');
      this.render = { kind: 'identify_prop', controller: null, port: null, prop, pattern: { kind: 'solid_w' } };
      return;
    }
    if (on) throw new PatchError('InvalidParams', 'missing `controller` or `target`');
    this.identifies = [];
    if (this.render?.kind === 'identify_prop') this.render = null;
  }

  wireByte(doc: unknown, p: Rec): void {
    const c = this.controllerOf(doc, p['controller'], p['port']);
    if (p['on'] === false) {
      if (this.render?.kind === 'wire_byte') this.render = null;
      return;
    }
    const port = c.ports.find((x) => x.index === p['port']);
    const byte = Number(p['byte']);
    if (port === undefined) throw new PatchError('NotFound', 'port', 'port');
    const order = portOrder(port);
    if (!Number.isInteger(byte) || byte < 0 || byte >= order.length)
      throw new PatchError(
        'InvalidParams',
        `the port's pixels have ${String(order.length)} bytes; there is no byte ${String(byte)}`,
      );
    const letter = order[byte] ?? 'R';
    const kind = letter === 'G' ? 'solid_g' : letter === 'B' ? 'solid_b' : letter === 'W' ? 'solid_w' : 'solid_r';
    this.render = { kind: 'wire_byte', controller: c.id, port: port.index, prop: null, pattern: { kind } };
  }

  /** `output.color_order.apply`: the `Set` and label to apply. */
  colorOrder(doc: unknown, p: Rec): { readonly label: string; readonly path: string; readonly value: Json } {
    const c = this.controllerOf(doc, p['controller'], p['port']);
    const pos = c.ports.findIndex((x) => x.index === p['port']);
    const port = c.ports[pos];
    if (port === undefined) throw new PatchError('NotFound', 'port', 'port');
    const answers = Array.isArray(p['answers']) ? (p['answers'] as SeenColor[]) : [];
    const r = orderFromAnswers(answers, portChannels(port));
    if (!r.ok) throw new PatchError('InvalidParams', r.reason);
    const value: Json =
      r.order.length === 3 ? `${r.order.charAt(0)}${r.order.slice(1).toLowerCase()}` : { Custom: r.order.split('') };
    return {
      label: `Colour order ${r.order}`,
      path: `/stage/controllers/${esc(c.id)}/ports/${String(pos)}/color_order`,
      value,
    };
  }
}
