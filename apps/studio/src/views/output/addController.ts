/**
 * Adding a controller by address (M1c-C1 §3.10): the form draft of the Add
 * controller sheet, its validation, and the one envelope it sends
 * (`add_controller` with a client ULID, then `set_ports`). "Add like this…"
 * starts from an existing controller: its protocol settings and ports (runs
 * dropped, patching stays explicit) with an empty address.
 *
 * The engine stores `Transport::Udp { ip: IpAddr, port: Option<u16> }`, so the
 * address is an IPv4 address with an optional `:port`; an empty port keeps the
 * protocol's default (Art-Net 6454, sACN 5568, DDP 4048).
 *
 * Owner: polish agent.
 */

import {
  colorOrderChoices,
  type ColorOrderJson,
  colorOrderText,
  type Controller,
  controllerProtocol,
  type EntityId,
  icInfo,
  type Json,
  type NewEntity,
  newUlid,
  type PatchEdit,
  type Port,
  type PortAddressing,
  stageCommand,
  uniqueName,
} from '@/model';

export type NewControllerProtocol = 'artnet' | 'sacn' | 'ddp';

export const NEW_PROTOCOLS: readonly { readonly value: NewControllerProtocol; readonly label: string }[] = [
  { value: 'artnet', label: 'Art-Net' },
  { value: 'sacn', label: 'sACN' },
  { value: 'ddp', label: 'DDP' },
];

/** The UDP port each protocol listens on when the address names none. */
export const DEFAULT_UDP_PORT: Readonly<Record<NewControllerProtocol, number>> = {
  artnet: 6454,
  sacn: 5568,
  ddp: 4048,
};

/** The universe numbering of each universe protocol (Art-Net counts from 0, sACN from 1). */
export const UNIVERSE_RANGE: Readonly<Record<'artnet' | 'sacn', { readonly min: number; readonly max: number }>> = {
  artnet: { min: 0, max: 32767 },
  sacn: { min: 1, max: 63999 },
};

export const MAX_PORTS = 48;
export const MAX_UNIVERSES_PER_PORT = 64;
/** The IC new ports get unless the form says otherwise (`lux-ic` id). */
export const DEFAULT_IC = 'ws2811';

/** What the sheet edits; numbers stay text so a half-typed value is not lost. */
export interface ControllerDraft {
  readonly name: string;
  readonly protocol: NewControllerProtocol;
  readonly address: string;
  readonly ports: string;
  readonly universesPerPort: string;
  readonly firstUniverse: string;
  readonly startChannel: string;
  readonly ic: string;
  /** A colour order value of `colorOrderChoices` ("GRB", "GRBW"), or '' for the IC default. */
  readonly colorOrder: string;
  /** "Add like this…": the controller whose settings and ports are copied. */
  readonly template: ControllerTemplate | null;
}

export interface ControllerTemplate {
  readonly name: string;
  readonly protocol: NewControllerProtocol;
  /** `Controller.output` of the original (its protocol settings, timing, colour profile). */
  readonly output: Json;
  /** The original ports without their runs. */
  readonly ports: readonly Port[];
  /**
   * The pre-filled port fields: while they are unchanged each copied port keeps its own
   * IC, colour order and addressing (ports of one box may differ); an edit applies to all.
   */
  readonly prefill: Pick<ControllerDraft, 'ic' | 'colorOrder' | 'universesPerPort' | 'firstUniverse' | 'startChannel'>;
}

export type DraftField = 'name' | 'address' | 'ports' | 'universesPerPort' | 'firstUniverse' | 'startChannel';
export type DraftErrors = Partial<Record<DraftField, string>>;

export interface NewController {
  readonly controller: NewEntity<Controller, 'name' | 'transport' | 'output'> & { readonly id: EntityId };
  readonly ports: readonly Port[];
}

export function isUniverseProtocol(p: NewControllerProtocol): p is 'artnet' | 'sacn' {
  return p === 'artnet' || p === 'sacn';
}

/** A blank draft: Art-Net, one port, one universe from the first universe, channel 1. */
export function blankDraft(takenNames: Iterable<string>): ControllerDraft {
  return {
    name: uniqueName('Controller', takenNames, true),
    protocol: 'artnet',
    address: '',
    ports: '1',
    universesPerPort: '1',
    firstUniverse: String(UNIVERSE_RANGE.artnet.min),
    startChannel: '1',
    ic: DEFAULT_IC,
    colorOrder: '',
    template: null,
  };
}

function portUniverse(p: Port | undefined): { readonly universe: number; readonly channel: number } | null {
  const a = p?.addressing;
  return typeof a === 'object' ? { universe: a.Absolute.universe, channel: a.Absolute.start_channel } : null;
}

/**
 * The draft for "Add like this…": `source`'s protocol, ports (count, universes, IC,
 * colour order) and settings, a fresh name and an empty address.
 */
export function draftLike(source: Controller, takenNames: Iterable<string>): ControllerDraft {
  const p = controllerProtocol(source);
  const protocol: NewControllerProtocol = p === 'sacn' || p === 'ddp' ? p : 'artnet';
  const first = source.ports[0];
  const a0 = portUniverse(first);
  const a1 = portUniverse(source.ports[1]);
  const step = a0 !== null && a1 !== null ? a1.universe - a0.universe : 1;
  const order = first === undefined ? null : colorOrderText(first.color_order);
  const range = isUniverseProtocol(protocol) ? UNIVERSE_RANGE[protocol] : UNIVERSE_RANGE.artnet;
  const prefill = {
    universesPerPort: String(step >= 1 && step <= MAX_UNIVERSES_PER_PORT ? step : 1),
    firstUniverse: String(a0?.universe ?? range.min),
    startChannel: String(a0?.channel ?? 1),
    ic: first?.ic ?? DEFAULT_IC,
    colorOrder: order ?? '',
  };
  return {
    name: uniqueName(source.name, takenNames),
    protocol,
    address: '',
    ports: String(Math.max(1, source.ports.length)),
    ...prefill,
    template: {
      name: source.name,
      protocol,
      output: structuredClone(source.output),
      ports: source.ports.map((port) => ({ ...structuredClone(port), runs: [] })),
      prefill,
    },
  };
}

/** A switch of protocol keeps the universe numbering valid (Art-Net 0…, sACN 1…). */
export function withProtocol(d: ControllerDraft, protocol: NewControllerProtocol): ControllerDraft {
  if (!isUniverseProtocol(protocol)) return { ...d, protocol };
  const range = UNIVERSE_RANGE[protocol];
  const first = Number(d.firstUniverse);
  const fits = d.firstUniverse.trim() !== '' && Number.isInteger(first) && first >= range.min && first <= range.max;
  return { ...d, protocol, firstUniverse: fits ? d.firstUniverse : String(range.min) };
}

const IPV4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;

/** `10.0.0.40` or `10.0.0.40:6454` → ip and port (null: the protocol default). */
export function parseAddress(
  raw: string,
): { readonly ip: string; readonly port: number | null } | { readonly error: string } {
  const text = raw.trim();
  if (text === '') return { error: 'Enter the controller’s IP address, e.g. 10.0.0.40.' };
  const colon = text.lastIndexOf(':');
  const host = colon < 0 ? text : text.slice(0, colon);
  const portText = colon < 0 ? null : text.slice(colon + 1);
  const m = IPV4.exec(host);
  if (m === null)
    return {
      error: /[a-z]/i.test(host)
        ? 'Use the controller’s IP address; the engine does not look up host names.'
        : 'Enter an IPv4 address such as 10.0.0.40 (optionally :port).',
    };
  const octets = m.slice(1).map(Number);
  if (octets.some((o) => o > 255)) return { error: 'Each part of the address is 0–255.' };
  const ip = octets.join('.');
  if (portText === null) return { ip, port: null };
  if (!/^\d{1,5}$/.test(portText)) return { error: 'The port after “:” is a number, 1–65535.' };
  const port = Number(portText);
  if (port < 1 || port > 65535) return { error: 'The port after “:” is a number, 1–65535.' };
  return { ip, port };
}

function intIn(text: string, min: number, max: number): number | null {
  const t = text.trim();
  if (!/^\d+$/.test(t)) return null;
  const n = Number(t);
  return n >= min && n <= max ? n : null;
}

/** Colour order choices for the draft's IC (3 or 4 channels). */
export function draftOrderChoices(
  d: ControllerDraft,
): readonly { readonly value: string; readonly json: ColorOrderJson }[] {
  return colorOrderChoices(icInfo(d.ic)?.channels ?? 3);
}

/** The protocol payload a new controller of `protocol` sends with (sACN by address is unicast). */
export function defaultOutput(protocol: NewControllerProtocol): Json {
  switch (protocol) {
    case 'artnet':
      return { protocol: { type: 'ArtNet' } };
    case 'sacn':
      return { protocol: { type: 'Sacn', transport: 'Unicast' } };
    case 'ddp':
      return { protocol: { type: 'Ddp' } };
  }
}

const BLANK_PORT: Omit<Port, 'index' | 'addressing' | 'ic' | 'color_order'> = {
  kind: 'Pixel',
  null_pixels_start: 0,
  null_pixels_end: 0,
  reverse: false,
  grouping: 'None',
  output: {},
  max_pixels: null,
  runs: [],
};

/**
 * Validates the draft against the names in use; on success the controller entity
 * (with a client ULID) and its ports.
 */
export function validateDraft(
  d: ControllerDraft,
  takenNames: Iterable<string>,
  id: () => EntityId = newUlid,
): { readonly errors: DraftErrors } | { readonly value: NewController } {
  const errors: DraftErrors = {};
  const name = d.name.trim();
  const taken = new Set([...takenNames].map((n) => n.toLowerCase()));
  if (name === '') errors.name = 'Enter a name for the controller.';
  else if (Array.from(name).length > 64) errors.name = 'Use at most 64 characters.';
  else if (taken.has(name.toLowerCase())) errors.name = 'Another controller already has this name.';

  const address = parseAddress(d.address);
  if ('error' in address) errors.address = address.error;

  const ports = intIn(d.ports, 1, MAX_PORTS);
  if (ports === null) errors.ports = `Enter 1–${String(MAX_PORTS)} ports.`;

  let addressing: ((i: number) => PortAddressing) | null = () => 'PortNative';
  if (isUniverseProtocol(d.protocol)) {
    const range = UNIVERSE_RANGE[d.protocol];
    const per = intIn(d.universesPerPort, 1, MAX_UNIVERSES_PER_PORT);
    const first = intIn(d.firstUniverse, range.min, range.max);
    const channel = intIn(d.startChannel, 1, 512);
    if (per === null) errors.universesPerPort = `Enter 1–${String(MAX_UNIVERSES_PER_PORT)} universes per port.`;
    if (first === null)
      errors.firstUniverse = `${d.protocol === 'artnet' ? 'Art-Net' : 'sACN'} universes are ${String(range.min)}–${String(range.max)}.`;
    if (channel === null) errors.startChannel = 'The start channel is 1–512.';
    if (per !== null && first !== null && ports !== null && first + ports * per - 1 > range.max)
      errors.firstUniverse = `${String(ports)} ports × ${String(per)} universes from ${String(first)} pass universe ${String(range.max)}.`;
    addressing =
      per === null || first === null || channel === null
        ? null
        : (i) => ({ Absolute: { universe: first + i * per, start_channel: channel } });
  }
  if (Object.keys(errors).length > 0 || ports === null || addressing === null || 'error' in address) return { errors };

  const order = draftOrderChoices(d).find((o) => o.value === d.colorOrder)?.json ?? null;
  const ic = d.ic.trim() === '' ? null : d.ic.trim();
  const template = d.template !== null && d.template.protocol === d.protocol ? d.template : null;
  const keepPixels = template !== null && d.ic === template.prefill.ic && d.colorOrder === template.prefill.colorOrder;
  const keepAddressing =
    template !== null &&
    d.universesPerPort === template.prefill.universesPerPort &&
    d.firstUniverse === template.prefill.firstUniverse &&
    d.startChannel === template.prefill.startChannel;
  const built: Port[] = [];
  for (let i = 0; i < ports; i++) {
    const own = template?.ports[i];
    const like = own ?? template?.ports[template.ports.length - 1];
    built.push({
      ...structuredClone(like ?? BLANK_PORT),
      index: i,
      addressing: keepAddressing && own !== undefined ? own.addressing : addressing(i),
      ic: keepPixels && like !== undefined ? (like.ic ?? ic) : ic,
      color_order: keepPixels && like !== undefined ? like.color_order : order,
      runs: [],
    });
  }
  const output = template === null ? defaultOutput(d.protocol) : structuredClone(template.output);
  return {
    value: {
      controller: { id: id(), name, transport: { Udp: { ip: address.ip, port: address.port } }, output, enabled: true },
      ports: built,
    },
  };
}

type MutRec = Record<string, unknown>;

function mrec(v: unknown): MutRec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as MutRec) : null;
}

/**
 * The one undoable envelope that adds `c`: `add_controller` (appended to
 * `controller_order` at `index`) then `set_ports`, with the predicted controller
 * shown at once.
 */
export function addControllerEdit(c: NewController, index: number): PatchEdit {
  const { id } = c.controller;
  return {
    label: `Add controller ${c.controller.name}`,
    commands: [
      stageCommand({ op: 'add_controller', controller: c.controller, index }),
      stageCommand({ op: 'set_ports', controller: id, ports: c.ports }),
    ],
    predict: (draft) => {
      const stage = mrec(mrec(draft)?.['stage']);
      if (stage === null) return;
      const controllers = mrec(stage['controllers']) ?? {};
      stage['controllers'] = controllers;
      controllers[id] = { ...structuredClone(c.controller), ports: structuredClone(c.ports), tags: [] };
      const order = Array.isArray(stage['controller_order']) ? (stage['controller_order'] as unknown[]) : [];
      stage['controller_order'] = order;
      if (!order.includes(id)) order.splice(Math.max(0, Math.min(order.length, index)), 0, id);
    },
  };
}
