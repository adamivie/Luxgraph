/**
 * Deterministic node card geometry: size and port anchor positions computed
 * from the descriptor, the node's wired param rows and the LOD, never
 * measured from the DOM. Wires, hit tests and the minimap use the same
 * numbers as the CSS of the card (shared constants), so nothing reads layout
 * on the hot path (07 §23.1 budget).
 *
 * Owner: canvas agent.
 */

import {
  type EdgeDoc,
  type EntityId,
  type InterfacePortDoc,
  isImageType,
  isScalarPreviewType,
  type NodeDescriptor,
  type NodeDoc,
  paramPortType,
  parsePortTypeSpec,
  type PortKeyDoc,
  REROUTE_NODE_TYPE,
  specDefault,
} from '@/model';

import { type Lod } from '../graphEditorStore';
import { NODE_METRICS, REROUTE_SIZE, SCALAR_STRIP_H } from './metrics';

export { NODE_METRICS, REROUTE_SIZE, SCALAR_STRIP_H } from './metrics';

export interface PortAnchor {
  readonly port: PortKeyDoc;
  /** Offset from the node's top-left (px at zoom 1). */
  readonly dx: number;
  readonly dy: number;
  /** Row label (descriptor/interface label; the key for ports known only from edges). */
  readonly label: string;
  /** Declared type: a `PortTypeSpec` JSON for ports, the param's wire type for params, null when unknown. */
  readonly spec: unknown;
  /** Required input with nothing wired (red ring, E0204). */
  readonly required: boolean;
}

/** What the thumbnail slot shows: an image tap or a scalar/colour strip (07 §8.6). */
export type ThumbnailKind = 'thumb' | 'scalar';

export interface NodeGeometry {
  readonly w: number;
  readonly h: number;
  readonly inputs: readonly PortAnchor[];
  readonly outputs: readonly PortAnchor[];
  /** Param rows shown on the card (wired params always; others when `full`). */
  readonly params: readonly PortAnchor[];
  /** Thumbnail slot, when the node has a previewable output and the LOD shows it. */
  readonly thumbnail: {
    readonly dx: number;
    readonly dy: number;
    readonly w: number;
    readonly h: number;
    readonly kind: ThumbnailKind;
  } | null;
  /** Drawn as a 12 px dot (reroute nodes). */
  readonly dot: boolean;
}

/** Extra inputs for nodes whose ports are not in the descriptor (linked subgraphs: the library's interface). */
export interface GeometryOptions {
  readonly interface?: {
    readonly inputs: readonly InterfacePortDoc[];
    readonly outputs: readonly InterfacePortDoc[];
  } | null;
}

interface PortDecl {
  readonly key: string;
  readonly label: string;
  readonly spec: unknown;
  readonly required: boolean;
}

function fromInterface(ports: readonly InterfacePortDoc[]): PortDecl[] {
  return ports.map((p) => ({ key: p.key, label: p.label === '' ? p.key : p.label, spec: p.ty, required: p.required }));
}

function portsOf(
  node: NodeDoc,
  descriptor: NodeDescriptor | undefined,
  incident: readonly EdgeDoc[],
  options: GeometryOptions | undefined,
): { readonly inputs: PortDecl[]; readonly outputs: PortDecl[] } {
  const iface =
    node.subgraph?.kind === 'inline'
      ? node.subgraph.graph.interface
      : node.subgraph?.kind === 'linked'
        ? options?.interface
        : null;
  let inputs: PortDecl[];
  let outputs: PortDecl[];
  if (iface !== undefined && iface !== null) {
    inputs = fromInterface(iface.inputs);
    outputs = fromInterface(iface.outputs);
  } else if (descriptor !== undefined) {
    inputs = descriptor.inputs.map((p) => ({ key: p.key, label: p.label, spec: p.type, required: p.required }));
    outputs = descriptor.outputs.map((p) => ({ key: p.key, label: p.label, spec: p.type, required: false }));
  } else {
    inputs = [];
    outputs = [];
  }
  // Ports referenced by edges but not declared (unknown type, stale interface) still get a row so the wire lands somewhere.
  for (const e of incident) {
    if (e.to.node === node.id && e.to.port.dir === 'in' && !inputs.some((p) => p.key === e.to.port.key))
      inputs.push({ key: e.to.port.key, label: e.to.port.key, spec: null, required: false });
    if (e.from.node === node.id && e.from.port.dir === 'out' && !outputs.some((p) => p.key === e.from.port.key))
      outputs.push({ key: e.from.port.key, label: e.from.port.key, spec: null, required: false });
  }
  return { inputs, outputs };
}

/** The thumbnail kind of a node's first output, from its declared spec (polymorphic specs use their default). */
export function thumbnailKindOf(spec: unknown): ThumbnailKind | null {
  const parsed = parsePortTypeSpec(spec);
  if (parsed === null) return null;
  const t = specDefault(parsed);
  if (isImageType(t)) return 'thumb';
  if (isScalarPreviewType(t)) return 'scalar';
  return null;
}

/**
 * Geometry of one node. `descriptor` is undefined for unknown types (the card
 * then shows the stored ports from incident edges and an E0101 badge).
 */
export function nodeGeometry(
  node: NodeDoc,
  descriptor: NodeDescriptor | undefined,
  incident: readonly EdgeDoc[],
  lod: Lod,
  collapsed: boolean,
  options?: GeometryOptions,
): NodeGeometry {
  const M = NODE_METRICS;
  const { inputs, outputs } = portsOf(node, descriptor, incident, options);
  const wiredIn = new Set<string>();
  const wiredParams = new Set<string>();
  for (const e of incident) {
    if (e.to.node !== node.id) continue;
    if (e.to.port.dir === 'in') wiredIn.add(e.to.port.key);
    else if (e.to.port.dir === 'param') wiredParams.add(e.to.port.key);
  }
  const required = (p: PortDecl): boolean => p.required && !wiredIn.has(p.key);

  if (node.ty === REROUTE_NODE_TYPE) {
    const c = REROUTE_SIZE / 2;
    const anchor = (dir: 'in' | 'out', p: PortDecl): PortAnchor => ({
      port: { dir, key: p.key },
      dx: c,
      dy: c,
      label: p.label,
      spec: p.spec,
      required: false,
    });
    return {
      w: REROUTE_SIZE,
      h: REROUTE_SIZE,
      inputs: inputs.map((p) => anchor('in', p)),
      outputs: outputs.map((p) => anchor('out', p)),
      params: [],
      thumbnail: null,
      dot: true,
    };
  }

  const w = lod === 'full' ? M.width : M.compactWidth;
  // Params on the card: wired ones always (their wire needs an anchor), modulatable wireable ones at full LOD.
  const paramDecls: PortDecl[] = [];
  for (const p of descriptor?.params ?? []) {
    const ty = paramPortType(p.spec);
    if (ty === null) continue;
    if (wiredParams.has(p.key) || (lod === 'full' && !collapsed && p.modulatable))
      paramDecls.push({ key: p.key, label: p.label, spec: ty, required: false });
  }
  for (const key of wiredParams)
    if (!paramDecls.some((p) => p.key === key)) paramDecls.push({ key, label: key, spec: null, required: false });

  if (collapsed) {
    const mid = M.header / 2;
    const at = (dir: 'in' | 'out' | 'param', p: PortDecl, x: number): PortAnchor => ({
      port: { dir, key: p.key },
      dx: x,
      dy: mid,
      label: p.label,
      spec: p.spec,
      required: dir === 'in' && required(p),
    });
    return {
      w,
      h: M.header,
      inputs: inputs.map((p) => at('in', p, 0)),
      outputs: outputs.map((p) => at('out', p, w)),
      params: paramDecls.filter((p) => wiredParams.has(p.key)).map((p) => at('param', p, 0)),
      thumbnail: null,
      dot: false,
    };
  }

  let y = M.header;
  let thumbnail: NodeGeometry['thumbnail'] = null;
  // Light is the content (07 VD-5): thumbnails stay at full and compact detail; only the
  // block LOD (zoomed far out, 07 §8 "LOD cards") drops them.
  // Subgraph hosts have no slot: the engine inlines them, so a `node_tap` on the host has no
  // value to read (the scheduler never taps them, `previewPort`), and an empty box would read as broken.
  const kind = lod === 'blocks' || node.subgraph !== null ? null : thumbnailKindOf(outputs[0]?.spec);
  if (kind !== null) {
    const tw = w - 2 * M.padding;
    const th = kind === 'thumb' ? Math.round((tw * M.thumbnail.h) / M.thumbnail.w) : SCALAR_STRIP_H;
    thumbnail = { dx: M.padding, dy: y + M.padding, w: tw, h: th, kind };
    y += th + 2 * M.padding;
  } else {
    y += M.padding / 2;
  }
  const rows = Math.max(inputs.length, outputs.length);
  const inAnchors = inputs.map((p, i): PortAnchor => ({
    port: { dir: 'in', key: p.key },
    dx: 0,
    dy: y + i * M.portRow + M.portRow / 2,
    label: p.label,
    spec: p.spec,
    required: required(p),
  }));
  const outAnchors = outputs.map((p, i): PortAnchor => ({
    port: { dir: 'out', key: p.key },
    dx: w,
    dy: y + i * M.portRow + M.portRow / 2,
    label: p.label,
    spec: p.spec,
    required: false,
  }));
  y += rows * M.portRow;
  const paramAnchors = paramDecls.map((p, i): PortAnchor => ({
    port: { dir: 'param', key: p.key },
    dx: 0,
    dy: y + i * M.paramRow + M.paramRow / 2,
    label: p.label,
    spec: p.spec,
    required: false,
  }));
  y += paramDecls.length * M.paramRow;
  return {
    w,
    h: y + M.padding / 2,
    inputs: inAnchors,
    outputs: outAnchors,
    params: paramAnchors,
    thumbnail,
    dot: false,
  };
}

/** The anchor of a port in a geometry. */
export function findAnchor(geometry: NodeGeometry, port: PortKeyDoc): PortAnchor | undefined {
  const list = port.dir === 'out' ? geometry.outputs : port.dir === 'in' ? geometry.inputs : geometry.params;
  return list.find((a) => a.port.key === port.key);
}

/** World position of a port anchor (`pos + offset`), with an optional drag offset for moving nodes. */
export function anchorWorld(
  node: NodeDoc,
  geometry: NodeGeometry,
  port: PortKeyDoc,
  drag: { readonly ids: ReadonlySet<EntityId>; readonly dx: number; readonly dy: number } | null,
): readonly [number, number] | null {
  const a = findAnchor(geometry, port);
  if (a === undefined) return null;
  const ox = drag?.ids.has(node.id) === true ? drag.dx : 0;
  const oy = drag?.ids.has(node.id) === true ? drag.dy : 0;
  return [node.pos[0] + a.dx + ox, node.pos[1] + a.dy + oy];
}
