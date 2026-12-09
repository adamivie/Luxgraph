/**
 * The graph canvas (07 §8.1): a focusable application region holding, back
 * to front, the dot-grid background, the wire `<canvas>` (`WireLayer`), the
 * virtualised node layer (`NodeLayer`, one CSS transform for pan/zoom), the
 * converter glyph buttons, ghosts of pending edits, the marquee, and the
 * minimap. Pointer and key events go through `interaction.step`; effects are
 * run here (selection, `graphEdits`, palette, subgraph entry).
 *
 * Accessible name: "Graph {name}"; `aria-describedby` points at the
 * keyboard help; nodes are reachable with arrow keys / Tab (B2 doc §8).
 *
 * Owner: canvas agent.
 */

import {
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactElement,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from 'react';
import { useStore } from 'zustand';

import { tokens, useFxMode, useReducedMotion } from '@/design';
import {
  AUTO_CONVERTERS,
  classifyDrop,
  type DropClass,
  type EdgeDoc,
  type EntityId,
  graphPointer,
  graphSummaries,
  type GraphRead,
  type GraphTarget,
  isLossyChain,
  type LocalEdit,
  newUlid,
  type NodeCatalogue,
  nodeDisplayName,
  nodeJson,
  parsePortTypeSpec,
  type PortKeyDoc,
  portLook,
  type PortType,
  type PortTypeSpec,
  readGraphAt,
  type ResolvedTypes,
  REROUTE_NODE_TYPE,
  targetKey,
} from '@/model';
import { type MenuItem, useServices } from '@/shell';
import { ghostsOf } from '@/state';

import { emitGraphEvent, enterHost, duplicateEdits, onGraphEvent } from '../commands/graphActions';
import { applyGraphEdits, type GraphGhostValue, parseGraphGhost } from '../commands/graphEdits';
import { graphStoreFor, type NodeDiagnostics } from '../graphContext';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { type Interaction, type PortEnd, type Viewport } from '../graphEditorStore';
import { EdgeInspector } from '../inspector/EdgeInspector';
import { MATERIALIZE_LABEL, materializeBlocked, sendMaterialize } from '../inspector/materialize';
import { GhostNode } from '../panels/GhostNode';
import { NODE_TYPE_MIME, usePaletteGhost } from '../panels/NodePalette';
import { useNodeTaps } from '../thumbnails/useNodeTaps';
import * as css from './canvas.css';
import { ConverterGlyphOverlay, type WorldGlyph } from './ConverterGlyphs';
import { type CanvasEvent, type Effect, type HitTarget, step, type StepContext } from './interaction';
import { Minimap, MINIMAP_CORNER, minimapCovers } from './Minimap';
import { anchorWorld, findAnchor, type NodeGeometry } from './nodeGeometry';
import { NodeLayer } from './NodeLayer';
import { EMPTY_PERF_VIEW, perfBadges, perfEdgeBadges } from '../perf/perfModel';
import { usePerfTelemetry } from '../perf/perfStore';
import { portId, shownType } from './NodeCard';
import { globalFrameSource } from './frameCoalescer';
import { GridMotion } from './gridMotion';
import { MountedSet, type MountInputs } from './mountedSet';
import { buildScene, type Scene } from './scene';
import { freeSpot, NEW_NODE_SIZE } from './placement';
import { SpatialIndex } from './spatialIndex';
import {
  fitBoundsClear,
  intersects,
  nodeLayerTransform,
  type Rect,
  revealRect,
  screenToWorld,
  type ViewportSource,
  visibleWorld,
  wheelZoomFactor,
  worldToScreen,
  zoomAt,
} from './viewportMath';
import { createWireHost, type WireHost } from './wireHost';
import { type BlockDraw, type WireDraw, type WireScene } from './WireLayer';
import { type WireContent } from './wireRenderer';
import { curveBounds, curvePoint, distanceToCurve, polylineCrosses, wireCurve } from './wireGeometry';

/** Frames a reveal request waits for a just-created node to enter the scene. */
const REVEAL_TRIES = 30;

export interface GraphCanvasProps {
  readonly target: GraphTarget;
  readonly read: GraphRead;
  readonly catalogue: NodeCatalogue;
  readonly types: ResolvedTypes | null;
  readonly diagnostics: NodeDiagnostics;
  /** Linked library graph or show lock: every editing affordance is disabled with this reason. */
  readonly readOnlyReason: string | null;
}

/** World margin of the node layer's extent box around the graph bounds (NodeLayer). */
const LAYER_EXTENT_MARGIN = 2048;

/** Screen radius of a port hit (px). */
const PORT_HIT_PX = 9;
/** Screen distance of a wire hit (px, 07 §8 "≤ 6 px"). */
const WIRE_HIT_PX = 6;

/** Merges the pending graph ghosts of `pointer` into one diff (newest last). */
export function pendingGhost(
  ghosts: readonly { readonly kind: string; readonly path: string; readonly value?: unknown }[],
  pointer: string,
): GraphGhostValue | null {
  let merged: GraphGhostValue | null = null;
  for (const g of ghosts) {
    if (g.kind !== 'create' || g.path !== pointer) continue;
    const v = parseGraphGhost(g.value);
    if (v === null) continue;
    merged =
      merged === null
        ? v
        : {
            schema: v.schema,
            addNodes: [...merged.addNodes, ...v.addNodes],
            addEdges: [...merged.addEdges, ...v.addEdges],
            removeNodes: [...merged.removeNodes, ...v.removeNodes],
            removeEdges: [...merged.removeEdges, ...v.removeEdges],
          };
  }
  return merged;
}

/** The declared or resolved type information of a port for drop classification. */
function portTypeInfo(scene: Scene, types: ResolvedTypes | null, end: PortEnd): PortType | PortTypeSpec | null {
  const g = scene.geometry.get(end.node);
  const a = g === undefined ? undefined : findAnchor(g, end.port);
  if (a === undefined) return null;
  const dir = end.port.dir === 'out' ? 'out' : 'in';
  const resolved = types?.get(end.node, dir, end.port.key)?.type;
  if (resolved !== undefined && resolved !== null) return resolved;
  if (end.port.dir === 'param') return typeof a.spec === 'string' ? (a.spec as PortType) : null;
  return parsePortTypeSpec(a.spec);
}

function classifyEnds(scene: Scene, types: ResolvedTypes | null, from: PortEnd, to: PortEnd): DropClass {
  const f = portTypeInfo(scene, types, from);
  const t = portTypeInfo(scene, types, to);
  if (f === null || t === null) return { kind: 'exact' };
  return classifyDrop(f, t);
}

function nodeRect(scene: Scene, id: EntityId): Rect | null {
  const n = scene.nodes.get(id);
  const g = scene.geometry.get(id);
  return n === undefined || g === undefined ? null : { x: n.pos[0], y: n.pos[1], w: g.w, h: g.h };
}

function unionRects(rects: readonly Rect[]): Rect | null {
  if (rects.length === 0) return null;
  let x0 = Number.POSITIVE_INFINITY;
  let y0 = Number.POSITIVE_INFINITY;
  let x1 = Number.NEGATIVE_INFINITY;
  let y1 = Number.NEGATIVE_INFINITY;
  for (const r of rects) {
    x0 = Math.min(x0, r.x);
    y0 = Math.min(y0, r.y);
    x1 = Math.max(x1, r.x + r.w);
    y1 = Math.max(y1, r.y + r.h);
  }
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

interface Offer {
  readonly from: PortEnd;
  readonly to: PortEnd;
  readonly nodeType: string;
  readonly label: string;
  readonly inPort: string;
  readonly outPort: string;
  readonly replacing: EntityId | null;
  readonly x: number;
  readonly y: number;
}

/** Primary output type colour of a node (blocks LOD, minimap). */
function blockColor(types: ResolvedTypes | null, id: EntityId, g: NodeGeometry): string {
  const out = g.outputs[0];
  const t = out === undefined ? null : shownType(types, id, out);
  return t === null ? tokens.color.port.Geometry : tokens.color.port[portLook(t).color];
}

export function GraphCanvas({
  target,
  read,
  catalogue,
  types,
  diagnostics,
  readOnlyReason,
}: GraphCanvasProps): ReactElement {
  const services = useServices();
  const store = graphStoreFor(services);
  // The viewport is not read by rendering: pan/zoom frames are applied imperatively (node layer
  // transform, grid, wire canvas, minimap) from a store subscription, and the canvas re-renders
  // only when what it shows changes (mounted cards, LOD, overlays). Overlays drawn in screen space
  // during an interaction (marquee, cut line, dragged wire's glyph) follow it while they are shown.
  const overlayViewport = useStore(store, (s) => (followsViewport(s.interaction) ? s.viewport : null));
  const lod = useStore(store, (s) => s.lod);
  const size = useStore(store, (s) => s.viewportSize);
  const selection = useStore(store, (s) => s.selection);
  const interaction = useStore(store, (s) => s.interaction);
  const snap = useStore(store, (s) => s.snap);
  const showMinimap = useStore(store, (s) => s.showMinimap);
  const hoverEdge = useStore(store, (s) => s.hoverEdge);
  const pinned = useStore(store, (s) => s.pinned);
  const pending = useStore(services.store, (s) => s.doc);
  const graphsView = useStore(services.store, (s) => s.doc.view['graphs']);
  const fx = useFxMode();
  const reducedMotion = useReducedMotion();
  const helpId = useId();
  const rootRef = useRef<HTMLDivElement>(null);
  const wiresRef = useRef<HTMLDivElement>(null);
  const wireHostRef = useRef<WireHost | null>(null);
  const nodeLayerRef = useRef<HTMLDivElement>(null);
  const gridMotionRef = useRef<HTMLDivElement>(null);
  const [tabStop, setTabStop] = useState<EntityId | null>(null);
  const [offer, setOffer] = useState<Offer | null>(null);
  const [inspecting, setInspecting] = useState<EntityId | null>(null);
  const readOnly = readOnlyReason !== null;
  const key = targetKey(target);
  const pointer = graphPointer(target);

  const ghosts = useMemo(() => ghostsOf(pending), [pending]);
  const ghost = useMemo(() => pendingGhost(ghosts, pointer), [ghosts, pointer]);
  const working = useMemo(
    () => ghosts.some((g) => g.kind === 'spinner' && g.path.startsWith(graphPointer({ root: target.root, chain: [] }))),
    [ghosts, target.root],
  );
  const interfaces = useCallback(
    (library: EntityId) => readGraphAt({ graphs: graphsView }, { root: library, chain: [] })?.graph.interface ?? null,
    [graphsView],
  );
  const scene = useMemo(
    () => buildScene(read.graph, catalogue, lod, ghost, interfaces),
    [read.graph, catalogue, lod, ghost, interfaces],
  );

  // Spatial index: one per target, updated incrementally from the scene geometry.
  // eslint-disable-next-line react-hooks/exhaustive-deps -- a new target gets a new index.
  const index = useMemo(() => new SpatialIndex(256), [key]);
  const indexed = useMemo(() => {
    const seen = new Set<EntityId>();
    for (const [id, n] of scene.nodes) {
      const g = scene.geometry.get(id);
      if (g === undefined) continue;
      index.set(id, { x: n.pos[0], y: n.pos[1], w: g.w, h: g.h });
      seen.add(id);
    }
    for (const id of [...index.ids()]) if (!seen.has(id)) index.delete(id);
    return { index, scene };
  }, [index, scene]);

  const drag =
    interaction.kind === 'drag-nodes' && interaction.moved
      ? { ids: new Set(interaction.nodes), dx: interaction.dx, dy: interaction.dy }
      : null;
  const dragKey = drag === null ? '' : `${[...drag.ids].join(',')}|${String(drag.dx)}|${String(drag.dy)}`;
  // eslint-disable-next-line react-hooks/exhaustive-deps -- `dragKey` captures the drag by value.
  const dragMemo = useMemo(() => drag, [dragKey]);

  const viewportSource = useMemo(
    (): ViewportSource => ({
      get: () => store.getState().viewport,
      subscribe: (fn) =>
        store.subscribe((next, prev) => {
          if (next.viewport !== prev.viewport) fn(next.viewport);
        }),
    }),
    [store],
  );

  // Mounted cards: recomputed on viewport changes, re-rendering only when the set changes.
  // eslint-disable-next-line react-hooks/exhaustive-deps -- a fresh mounted set per graph level.
  const mountedSet = useMemo(() => new MountedSet(globalFrameSource()), [key]);
  // (A frame still pending for an old level's set only notifies its no-longer-subscribed listeners.)
  const hasSize = size.w > 0 && size.h > 0;
  const order = useMemo(() => [...indexed.scene.nodes.keys()], [indexed]);
  const mountInput = useMemo(
    (): MountInputs => ({
      order,
      query: (r) => indexed.index.query(r),
      rectOf: (id) => indexed.index.rectOf(id),
      lod,
      size,
      layout: typeof ResizeObserver !== 'undefined',
      selected: selection.nodes,
      dragged: dragMemo?.ids ?? [],
    }),
    [order, indexed, lod, size, selection.nodes, dragMemo],
  );
  const mountedNow = useCallback(
    () => mountedSet.get(store.getState().viewport, mountInput),
    [mountedSet, store, mountInput],
  );
  const subscribeMounted = useCallback(
    (fn: () => void) => {
      const offStore = store.subscribe(fn);
      const offAdmit = mountedSet.subscribe(fn);
      return () => {
        offStore();
        offAdmit();
      };
    },
    [store, mountedSet],
  );
  const visible = useSyncExternalStore(subscribeMounted, mountedNow, mountedNow);

  // The node layer's extent box (NodeLayer): the graph bounds with a margin, so cards dragged a
  // little past the edge stay in the one layer. Changes only when the graph's bounds do.
  const extent = useMemo((): Rect | null => {
    const b = indexed.index.bounds();
    return b === null
      ? null
      : {
          x: b.x - LAYER_EXTENT_MARGIN,
          y: b.y - LAYER_EXTENT_MARGIN,
          w: b.w + 2 * LAYER_EXTENT_MARGIN,
          h: b.h + 2 * LAYER_EXTENT_MARGIN,
        };
  }, [indexed]);

  const libraries = useMemo(
    () =>
      graphSummaries({ graphs: graphsView })
        .filter((g) => g.kind === 'Library')
        .map((g) => ({ id: g.id, name: g.name })),
    [graphsView],
  );
  const paletteGhost = usePaletteGhost(catalogue, read.graph.kind, libraries, (end) => {
    const n = scene.nodes.get(end.node);
    const g = scene.geometry.get(end.node);
    return n === undefined || g === undefined ? null : anchorWorld(n, g, end.port, null);
  });

  // Live thumbnails: the visible nodes are the tap candidates (07 §8.6, ≤ 8 taps).
  const taps = useNodeTaps(target, visible);
  // Per-node perf overlay (07 §8.8 R9): the stream runs only while the overlay is on.
  const perfState = usePerfTelemetry(target);
  const perfView = perfState.enabled ? perfState.view : EMPTY_PERF_VIEW;
  const perf = useMemo(() => perfBadges(perfView, diagnostics.byNode), [perfView, diagnostics.byNode]);
  // Hidden converter nodes add up on the wire they convert, drawn by its glyph (C1 §6.8).
  const edgePerf = useMemo(() => perfEdgeBadges(perfView), [perfView]);

  // Wires.
  const anchor = useCallback(
    (end: { readonly node: EntityId; readonly port: PortKeyDoc }): readonly [number, number] | null => {
      const n = scene.nodes.get(end.node);
      const g = scene.geometry.get(end.node);
      return n === undefined || g === undefined ? null : anchorWorld(n, g, end.port, dragMemo);
    },
    [scene, dragMemo],
  );
  const wires = useMemo(() => {
    const out: { readonly edge: EdgeDoc; readonly draw: WireDraw; readonly drop: DropClass | null }[] = [];
    for (const e of scene.edges) {
      const a = anchor(e.from);
      const b = anchor(e.to);
      if (a === null || b === null) continue;
      const g = scene.geometry.get(e.from.node);
      const fromAnchor = g === undefined ? undefined : findAnchor(g, e.from.port);
      const t = fromAnchor === undefined ? null : shownType(types, e.from.node, fromAnchor);
      const toG = scene.geometry.get(e.to.node);
      const toAnchor = toG === undefined ? undefined : findAnchor(toG, e.to.port);
      const tt = toAnchor === undefined ? null : shownType(types, e.to.node, toAnchor);
      const drop = t === null || tt === null ? null : classifyDrop(t, tt);
      out.push({
        edge: e,
        drop,
        draw: {
          id: e.id,
          curve: wireCurve(a[0], a[1], b[0], b[1]),
          look: t === null ? null : portLook(t),
          selected: selection.edges.has(e.id),
          hovered: hoverEdge === e.id,
          ghost: scene.ghostEdges.get(e.id) ?? null,
          late: (types?.get(e.to.node, 'in', e.to.port.key)?.latency ?? 0) > 0,
          error: (diagnostics.byEdge.get(e.id)?.length ?? 0) > 0,
        },
      });
    }
    return out;
  }, [scene, anchor, types, selection.edges, hoverEdge, diagnostics.byEdge]);

  const blocks = useMemo((): readonly BlockDraw[] => {
    const out: BlockDraw[] = [];
    for (const [id, n] of scene.nodes) {
      const g = scene.geometry.get(id);
      if (g === undefined) continue;
      const moving = dragMemo?.ids.has(id) === true;
      out.push({
        id,
        rect: { x: n.pos[0] + (moving ? dragMemo.dx : 0), y: n.pos[1] + (moving ? dragMemo.dy : 0), w: g.w, h: g.h },
        color: blockColor(types, id, g),
        selected: selection.nodes.has(id),
      });
    }
    return out;
  }, [scene, types, selection.nodes, dragMemo]);

  const draggingWire = useMemo((): WireScene['dragging'] => {
    if (interaction.kind !== 'drag-wire') return null;
    const a = anchor(interaction.from);
    if (a === null) return null;
    const g = scene.geometry.get(interaction.from.node);
    const fa = g === undefined ? undefined : findAnchor(g, interaction.from.port);
    const t = fa === undefined ? null : shownType(types, interaction.from.node, fa);
    const overAnchor = interaction.over === null ? null : anchor(interaction.over.end);
    const end = overAnchor ?? [interaction.x, interaction.y];
    const forward = interaction.from.port.dir === 'out';
    const curve = forward ? wireCurve(a[0], a[1], end[0], end[1]) : wireCurve(end[0], end[1], a[0], a[1]);
    return { curve, look: t === null ? null : portLook(t), drop: interaction.over?.drop ?? null };
  }, [interaction, anchor, scene, types]);

  const wireContent = useMemo(
    (): WireContent => ({
      wires: wires.map((w) => w.draw),
      dragging: draggingWire,
      blocks: lod === 'blocks' ? blocks : [],
      lowFx: fx === 'low',
      reducedMotion,
    }),
    [wires, draggingWire, lod, blocks, fx, reducedMotion],
  );

  // Drop classes of every visible port while a wire is dragged.
  const drops = useMemo(() => {
    if (interaction.kind !== 'drag-wire') return null;
    const from = interaction.from;
    const out = new Map<EntityId, Map<string, DropClass>>();
    for (const id of visible) {
      if (id === from.node) continue;
      const g = scene.geometry.get(id);
      if (g === undefined) continue;
      const m = new Map<string, DropClass>();
      const targets = from.port.dir === 'out' ? [...g.inputs, ...g.params] : g.outputs;
      for (const a of targets) {
        const end: PortEnd = { node: id, port: a.port };
        m.set(
          portId(a.port),
          from.port.dir === 'out' ? classifyEnds(scene, types, from, end) : classifyEnds(scene, types, end, from),
        );
      }
      out.set(id, m);
    }
    return out;
    // `interaction.from` identity is stable for the whole drag.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [interaction.kind === 'drag-wire' ? interaction.from : null, visible, scene, types]);

  const glyphs = useMemo((): readonly WorldGlyph[] => {
    if (lod === 'blocks') return [];
    const out: WorldGlyph[] = [];
    for (const w of wires) {
      if (w.drop?.kind !== 'auto') continue;
      const [wx, wy] = curvePoint(w.draw.curve, 0.5);
      const from = scene.nodes.get(w.edge.from.node);
      const to = scene.nodes.get(w.edge.to.node);
      const names = w.drop.chain.map((c) => AUTO_CONVERTERS[c].label).join(' then ');
      const fromName = from === undefined ? w.edge.from.node : nodeDisplayName(from, catalogue.get(from.ty)?.label);
      const toName = to === undefined ? w.edge.to.node : nodeDisplayName(to, catalogue.get(to.ty)?.label);
      out.push({
        edge: w.edge.id,
        chain: w.drop.chain,
        wx,
        wy,
        bounds: curveBounds(w.draw.curve),
        lossy: isLossyChain(w.drop.chain),
        description: `${names} on wire ${fromName} ${w.edge.from.port.key} → ${toName} ${w.edge.to.port.key}`,
      });
    }
    return out;
  }, [lod, wires, scene, catalogue]);

  // Converter glyph context menu (M1c-C1 X2): open the wire, or materialize its chain directly.
  const nativeMaterialize = useGraphFeature(GRAPH_FEATURES.materialize);
  const glyphMenu = useCallback(
    (edgeId: EntityId): readonly MenuItem[] => {
      const edge = read.graph.edges.get(edgeId);
      const chain = glyphs.find((g) => g.edge === edgeId)?.chain ?? [];
      return [
        {
          label: 'Open wire…',
          onSelect: () => {
            setInspecting(edgeId);
          },
        },
        {
          label: MATERIALIZE_LABEL,
          disabled:
            readOnlyReason !== null || edge === undefined || materializeBlocked(nativeMaterialize, chain) !== null,
          onSelect: () => {
            if (edge === undefined) return;
            void sendMaterialize(services, target, read.graph, catalogue, edge, chain);
          },
        },
      ];
    },
    [read.graph, glyphs, readOnlyReason, services, target, catalogue, nativeMaterialize],
  );

  const previewGlyph = useMemo(() => {
    if (
      interaction.kind !== 'drag-wire' ||
      interaction.over?.drop.kind !== 'auto' ||
      draggingWire === null ||
      overlayViewport === null
    )
      return null;
    const [mx, my] = curvePoint(draggingWire.curve, 0.5);
    const [x, y] = worldToScreen(overlayViewport, mx, my);
    return { x, y, chain: interaction.over.drop.chain };
  }, [interaction, draggingWire, overlayViewport]);

  // Wire canvas (wireHost.ts): created once, drawn off the main thread where supported. Content
  // goes over when it changes, the viewport on every pan/zoom frame (below).
  useLayoutEffect(() => {
    const el = wiresRef.current;
    if (el === null) return;
    const host = createWireHost(
      el,
      {
        portColors: tokens.color.port,
        unresolved: tokens.color.port.Geometry,
        error: tokens.color.state.error,
        ghost: tokens.color.state.ghost,
        selection: tokens.color.accent.ui,
      },
      { className: css.wireCanvas },
    );
    wireHostRef.current = host;
    return () => {
      host.dispose();
      wireHostRef.current = null;
    };
  }, []);
  useLayoutEffect(() => {
    wireHostRef.current?.setContent(wireContent);
  }, [wireContent]);
  useLayoutEffect(() => {
    const host = wireHostRef.current;
    if (host === null) return;
    const apply = (): void => {
      host.setSize(size.w, size.h, window.devicePixelRatio || 1);
    };
    apply();
    // A DPR change (window moved to another screen, browser zoom) re-sizes the backing store.
    const mq =
      typeof window.matchMedia === 'function'
        ? window.matchMedia(`(resolution: ${String(window.devicePixelRatio || 1)}dppx)`)
        : null;
    mq?.addEventListener('change', apply);
    return () => {
      mq?.removeEventListener('change', apply);
    };
  }, [size]);

  // Pan/zoom: every viewport change is applied here without rendering (node layer transform, grid,
  // wire canvas); the minimap and converter glyphs follow it themselves.
  useLayoutEffect(() => {
    const root = rootRef.current;
    const gridLayer = gridMotionRef.current;
    // The grid (gridMotion.ts): exact background at rest, a moved compositor layer during pan/zoom.
    // Plain properties, not custom properties: a custom property on the canvas would be inherited
    // by every mounted card, so each frame would restyle the whole subtree.
    const grid = root === null || gridLayer === null ? null : new GridMotion(root, gridLayer);
    const apply = (v: Viewport): void => {
      const layer = nodeLayerRef.current;
      if (layer !== null) layer.style.transform = nodeLayerTransform(v);
      const { w, h } = store.getState().viewportSize;
      grid?.move(v, w, h);
      wireHostRef.current?.setViewport(v);
    };
    const v0 = viewportSource.get();
    const layer = nodeLayerRef.current;
    if (layer !== null) layer.style.transform = nodeLayerTransform(v0);
    grid?.rest(v0);
    wireHostRef.current?.setViewport(v0);
    const off = viewportSource.subscribe(apply);
    return () => {
      off();
      grid?.dispose();
    };
  }, [viewportSource, store]);

  // Size.
  useEffect(() => {
    const el = rootRef.current;
    if (el === null) return;
    const apply = (): void => {
      const r = el.getBoundingClientRect();
      store.getState().setViewportSize(Math.round(r.width), Math.round(r.height));
    };
    apply();
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(apply);
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, [store]);

  // Latest render values for event handlers (refs are only touched outside render).
  const latest = useRef({
    scene,
    indexed,
    wires,
    selection,
    snap,
    readOnlyReason,
    types,
    lod,
    target,
    read,
    size,
  });
  useEffect(() => {
    latest.current = {
      scene,
      indexed,
      wires,
      selection,
      snap,
      readOnlyReason,
      types,
      lod,
      target,
      read,
      size,
    };
  });

  // Framing keeps the graph clear of the minimap's corner when it is shown (Minimap.tsx).
  const frameRect = useCallback(
    (rect: Rect | null): void => {
      const { size: sz } = latest.current;
      if (rect === null || sz.w === 0) return;
      const st = store.getState();
      st.setViewport(fitBoundsClear(rect, sz.w, sz.h, st.showMinimap ? MINIMAP_CORNER : null), performance.now());
    },
    [store],
  );

  // The minimap steps aside while a card is under it (re-checked on pan/zoom, resize and edits).
  const [minimapYields, setMinimapYields] = useState(false);
  useEffect(() => {
    if (!showMinimap || !hasSize) return;
    const check = (v: Viewport): void => {
      setMinimapYields(minimapCovers(v, size, (r) => indexed.index.query(r)));
    };
    check(viewportSource.get());
    return viewportSource.subscribe(check);
  }, [showMinimap, hasSize, size, indexed, viewportSource]);

  // Initial view per target: the stored `Graph.ui` viewport, else fit everything.
  const fitted = useRef<string | null>(null);
  useEffect(() => {
    if (!hasSize || fitted.current === key) return;
    fitted.current = key;
    const stored = read.graph.ui.viewport;
    if (stored !== null) store.getState().setViewport(stored, performance.now());
    else if (index.size > 0) frameRect(index.bounds());
    else store.getState().setViewport({ x: -size.w / 2, y: -size.h / 2, zoom: 1 }, performance.now());
  }, [hasSize, key, read.graph.ui.viewport, store, index, frameRect, size]);

  // A node just created (or jumped to) is brought fully on screen; it may appear in the scene a
  // frame or two after the edit resolves, so the request retries on the next frames.
  const revealNode = useCallback(
    (node: string): void => {
      const attempt = (tries: number): void => {
        const { scene: sc, size: sz } = latest.current;
        const v = store.getState().viewport;
        const rect = nodeRect(sc, node);
        if (rect === null) {
          if (tries > 0)
            requestAnimationFrame(() => {
              attempt(tries - 1);
            });
          return;
        }
        if (sz.w === 0) return;
        const next = revealRect(v, rect, sz.w, sz.h);
        if (next !== v) store.getState().setViewport(next, performance.now());
      };
      attempt(REVEAL_TRIES);
    },
    [store],
  );

  // Keyboard-opened palette: the new node lands at the requested point (default: the view centre)
  // or the nearest free spot, never on top of an existing card (placement.ts).
  const openPaletteFree = useCallback(
    (at: readonly [number, number] | null, fromPort: PortEnd | null) => {
      const { indexed: ix, size: sz } = latest.current;
      const v = store.getState().viewport;
      const occupied = (area: Rect): boolean => ix.index.query(area).length > 0;
      const want = (card: { readonly w: number; readonly h: number }): readonly [number, number] =>
        at ?? [v.x + sz.w / 2 / v.zoom - card.w / 2, v.y + sz.h / 2 / v.zoom - card.h / 2];
      // `at` places the palette; `place` re-runs the search with the chosen node's real size.
      store
        .getState()
        .openPalette(freeSpot(want(NEW_NODE_SIZE), occupied), fromPort, (card) => freeSpot(want(card), occupied, card));
    },
    [store],
  );

  // Requests from actions (frame, focus, add node).
  useEffect(
    () =>
      onGraphEvent(store, (ev) => {
        if (ev.t === 'focus') {
          rootRef.current?.focus();
          return;
        }
        if (ev.t === 'add-node') {
          openPaletteFree(null, null);
          return;
        }
        if (ev.t === 'reveal') {
          revealNode(ev.node);
          return;
        }
        const { scene: sc, indexed: ix, selection: sel } = latest.current;
        if (ev.what === 'all') frameRect(ix.index.bounds());
        else frameRect(unionRects([...sel.nodes].map((id) => nodeRect(sc, id)).filter((r) => r !== null)));
      }),
    [store, frameRect, openPaletteFree, revealNode],
  );

  // ------------------------------------------------------------------ hit testing

  const hitTest = useCallback(
    (sx: number, sy: number): HitTarget => {
      const { scene: sc, indexed: ix, wires: ws, lod: l } = latest.current;
      const v = store.getState().viewport;
      const [wx, wy] = screenToWorld(v, sx, sy);
      const r = PORT_HIT_PX / v.zoom;
      const near = ix.index.query({ x: wx - r, y: wy - r, w: 2 * r, h: 2 * r });
      if (l !== 'blocks') {
        let best: { end: PortEnd; d: number } | null = null;
        for (const id of near) {
          const n = sc.nodes.get(id);
          const g = sc.geometry.get(id);
          if (n === undefined || g === undefined) continue;
          for (const a of [...g.inputs, ...g.outputs, ...g.params]) {
            const d = Math.hypot(n.pos[0] + a.dx - wx, n.pos[1] + a.dy - wy);
            if (d <= r && (best === null || d < best.d)) best = { end: { node: id, port: a.port }, d };
          }
        }
        if (best !== null)
          return { kind: 'port', end: best.end, direction: best.end.port.dir === 'out' ? 'out' : 'in' };
      }
      const inside = near.filter((id) => {
        const rect = nodeRect(sc, id);
        return rect !== null && wx >= rect.x && wx <= rect.x + rect.w && wy >= rect.y && wy <= rect.y + rect.h;
      });
      if (inside.length > 0) {
        // Topmost = last in document order (later cards paint over earlier ones).
        const order = [...sc.nodes.keys()];
        inside.sort((a, b) => order.indexOf(a) - order.indexOf(b));
        const top = inside[inside.length - 1];
        if (top !== undefined) return { kind: 'node', node: top };
      }
      const tol = WIRE_HIT_PX / v.zoom;
      let bestEdge: { id: EntityId; d: number } | null = null;
      for (const w of ws) {
        const b = curveBounds(w.draw.curve);
        if (wx < b.x - tol || wx > b.x + b.w + tol || wy < b.y - tol || wy > b.y + b.h + tol) continue;
        const d = distanceToCurve(w.draw.curve, wx, wy);
        if (d <= tol && (bestEdge === null || d < bestEdge.d)) bestEdge = { id: w.edge.id, d };
      }
      if (bestEdge !== null) return { kind: 'edge', edge: bestEdge.id };
      return { kind: 'empty' };
    },
    [store],
  );

  // ------------------------------------------------------------------ effects

  const send = useCallback(
    async (edits: readonly LocalEdit[], label: string): Promise<boolean> => {
      const { target: t } = latest.current;
      const outer = readGraphAt(services.store.getState().doc.view, { root: t.root, chain: [] });
      if (outer === null) return false;
      const ok = await applyGraphEdits(services, t, outer.graph, edits, label);
      if (ok) {
        const touched = edits.flatMap((e) =>
          e.kind === 'move_nodes'
            ? e.moves.map((m) => m.node)
            : e.kind === 'set_bypass' || e.kind === 'set_param'
              ? [e.node]
              : [],
        );
        if (touched.length > 0) store.getState().noteEdited(touched, Date.now());
      }
      return ok;
    },
    [services, store],
  );

  const runEffects = useCallback(
    (effects: readonly Effect[], sx: number, sy: number): void => {
      const st = store.getState();
      for (const fx of effects) {
        switch (fx.kind) {
          case 'select':
            if (fx.nodes.length === 0 && fx.edges.length === 0 && fx.mode === 'replace') st.clearSelection();
            else st.select({ nodes: fx.nodes, edges: fx.edges }, fx.mode);
            break;
          case 'viewport':
            st.setViewport(fx.viewport, performance.now());
            break;
          case 'edit':
            void send(fx.edits, fx.label);
            break;
          case 'explicit-converter':
            setOffer({ ...fx, x: sx, y: sy });
            break;
          case 'duplicate': {
            const { read: r } = latest.current;
            const dup = duplicateEdits(r.graph, fx.nodes, fx.dx, fx.dy);
            if (dup.edits.length === 0) break;
            const label = dup.nodes.length === 1 ? 'Duplicate node' : `Duplicate ${String(dup.nodes.length)} nodes`;
            void send(dup.edits, label).then((ok) => {
              if (ok) store.getState().select({ nodes: dup.nodes }, 'replace');
            });
            break;
          }
          case 'palette':
            st.openPalette(fx.at, fx.fromPort);
            break;
          case 'enter-subgraph':
            enterHost(services, store, latest.current.read.graph, fx.host);
            break;
          case 'edge-inspector':
            setInspecting(fx.edge);
            break;
          case 'refused':
            services.toasts.push({ severity: 'info', message: fx.message, key: 'graph:refused' });
            break;
        }
      }
    },
    [services, store, send],
  );

  const stepContext = useCallback((): StepContext => {
    const {
      scene: sc,
      indexed: ix,
      wires: ws,
      selection: sel,
      snap: sn,
      readOnlyReason: ro,
      types: ty,
    } = latest.current;
    const v = store.getState().viewport;
    const edgeById = (id: EntityId): EdgeDoc | undefined => ws.find((w) => w.edge.id === id)?.edge;
    return {
      viewport: v,
      selection: sel,
      snap: sn,
      gridPx: store.getState().gridPx,
      readOnly: ro,
      classify: (from, to) => classifyEnds(sc, ty, from, to),
      edgeInto: (end) =>
        sc.edges.find((e) => e.to.node === end.node && e.to.port.dir === end.port.dir && e.to.port.key === end.port.key)
          ?.id ?? null,
      edgeSource: (id) => edgeById(id)?.from ?? null,
      edgeTarget: (id) => edgeById(id)?.to ?? null,
      positionOf: (id) => sc.nodes.get(id)?.pos ?? null,
      nodesIn: (rect) => ix.index.query(rect),
      wiresCrossing: (points) => ws.filter((w) => polylineCrosses(w.draw.curve, points)).map((w) => w.edge.id),
      neighbours: (x, y, exclude) => {
        const r = 400;
        return ix.index
          .query({ x: x - r, y: y - r, w: 2 * r, h: 2 * r })
          .filter((id) => !exclude.has(id))
          .map((id) => {
            const p = sc.nodes.get(id)?.pos ?? [0, 0];
            return { x: p[0], y: p[1] };
          });
      },
      isSubgraphHost: (id) => (sc.nodes.get(id)?.subgraph ?? null) !== null,
      mint: newUlid,
    };
  }, [store]);

  const dispatch = useCallback(
    (event: CanvasEvent, sx: number, sy: number): void => {
      const st = store.getState();
      const r = step(st.interaction, event, stepContext());
      if (r.interaction !== st.interaction) st.setInteraction(r.interaction);
      runEffects(r.effects, sx, sy);
    },
    [store, stepContext, runEffects],
  );

  // ------------------------------------------------------------------ pointer

  const local = (e: { clientX: number; clientY: number }): readonly [number, number] => {
    const el = rootRef.current;
    if (el === null) return [e.clientX, e.clientY];
    const r = el.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };
  const spaceDown = useRef(false);

  const insertReroute = (edgeId: EntityId, wx: number, wy: number): void => {
    const e = latest.current.wires.find((w) => w.edge.id === edgeId)?.edge;
    if (e === undefined) return;
    const id = newUlid();
    const edits: LocalEdit[] = [
      {
        kind: 'add_node',
        node: nodeJson({ id, ty: REROUTE_NODE_TYPE, pos: [Math.round(wx - 6), Math.round(wy - 6)] }),
      },
      { kind: 'disconnect', edge: e.id },
      { kind: 'connect', edge: { id: newUlid(), from: e.from, to: { node: id, port: { dir: 'in', key: 'in' } } } },
      { kind: 'connect', edge: { id: newUlid(), from: { node: id, port: { dir: 'out', key: 'out' } }, to: e.to } },
    ];
    void send(edits, 'Insert reroute');
  };

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>): void => {
    if (e.button !== 0 && e.button !== 1) return;
    const [sx, sy] = local(e);
    const target = hitTest(sx, sy);
    setOffer(null);
    if (target.kind === 'edge' && e.altKey && e.button === 0) {
      if (latest.current.readOnlyReason !== null) {
        services.toasts.push({ severity: 'info', message: latest.current.readOnlyReason, key: 'graph:refused' });
        return;
      }
      const [wx, wy] = screenToWorld(store.getState().viewport, sx, sy);
      insertReroute(target.edge, wx, wy);
      return;
    }
    e.currentTarget.setPointerCapture(e.pointerId);
    if (target.kind === 'node') setTabStop(target.node);
    rootRef.current?.focus({ preventScroll: true });
    dispatch(
      {
        type: 'pointer-down',
        button: e.button,
        sx,
        sy,
        target,
        shift: e.shiftKey,
        mod: e.ctrlKey || e.metaKey,
        alt: e.altKey,
        space: spaceDown.current,
      },
      sx,
      sy,
    );
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>): void => {
    const [sx, sy] = local(e);
    const st = store.getState();
    if (st.interaction.kind === 'idle') {
      const t = hitTest(sx, sy);
      st.setHover(t.kind === 'node' ? t.node : null, t.kind === 'edge' ? t.edge : null, performance.now());
      return;
    }
    const over = st.interaction.kind === 'drag-wire' ? hitTest(sx, sy) : ({ kind: 'empty' } as const);
    dispatch({ type: 'pointer-move', sx, sy, over }, sx, sy);
  };

  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>): void => {
    const [sx, sy] = local(e);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    if (store.getState().interaction.kind === 'idle') return;
    dispatch({ type: 'pointer-up', sx, sy, over: hitTest(sx, sy) }, sx, sy);
  };

  const onPointerCancel = (): void => {
    dispatch({ type: 'cancel' }, 0, 0);
  };

  const onDoubleClick = (e: React.MouseEvent<HTMLDivElement>): void => {
    const [sx, sy] = local(e);
    dispatch({ type: 'double-click', sx, sy, target: hitTest(sx, sy) }, sx, sy);
  };

  // Wheel: zoom at the pointer (mouse wheel, pinch), pan with two-finger scroll.
  useEffect(() => {
    const el = rootRef.current;
    if (el === null) return;
    // Wheels arrive faster than frames: deltas accumulate and apply once per animation frame.
    let panX = 0;
    let panY = 0;
    let factor = 1;
    let atX = 0;
    let atY = 0;
    let frame = 0;
    const flush = (): void => {
      frame = 0;
      const st = store.getState();
      let v = st.viewport;
      if (panX !== 0 || panY !== 0) v = { x: v.x + panX / v.zoom, y: v.y + panY / v.zoom, zoom: v.zoom };
      if (factor !== 1) v = zoomAt(v, factor, atX, atY);
      panX = 0;
      panY = 0;
      factor = 1;
      st.setViewport(v, performance.now());
    };
    const onWheel = (e: WheelEvent): void => {
      e.preventDefault();
      const r = el.getBoundingClientRect();
      const pan = !e.ctrlKey && e.deltaMode === 0 && (Math.abs(e.deltaX) > 0 || e.shiftKey);
      if (pan) {
        panX += e.shiftKey && e.deltaX === 0 ? e.deltaY : e.deltaX;
        panY += e.shiftKey && e.deltaX === 0 ? 0 : e.deltaY;
      } else {
        factor *= wheelZoomFactor(e.deltaY, e.deltaMode, e.ctrlKey);
        atX = e.clientX - r.left;
        atY = e.clientY - r.top;
      }
      if (frame === 0) frame = requestAnimationFrame(flush);
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => {
      el.removeEventListener('wheel', onWheel);
      if (frame !== 0) cancelAnimationFrame(frame);
    };
  }, [store]);

  // ------------------------------------------------------------------ keyboard

  const nudgeCommit = (): void => {
    const st = store.getState();
    const it = st.interaction;
    if (it.kind !== 'drag-nodes' || it.startX !== -1) return;
    dispatch({ type: 'pointer-up', sx: -1, sy: -1, over: { kind: 'empty' } }, 0, 0);
  };

  const focusNode = (id: EntityId): void => {
    setTabStop(id);
    const el = rootRef.current?.querySelector<HTMLElement>(`[data-node="${CSS.escape(id)}"]`);
    el?.focus({ preventScroll: true });
    const { scene: sc, size: sz } = latest.current;
    const v = store.getState().viewport;
    const rect = nodeRect(sc, id);
    if (rect === null || sz.w === 0) return;
    const view = visibleWorld(v, sz.w, sz.h, -40);
    if (!intersects(rect, view)) {
      store
        .getState()
        .setViewport(
          { x: rect.x + rect.w / 2 - sz.w / 2 / v.zoom, y: rect.y + rect.h / 2 - sz.h / 2 / v.zoom, zoom: v.zoom },
          performance.now(),
        );
    }
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (e.key === ' ') spaceDown.current = true;
    const { scene: sc, readOnlyReason: ro } = latest.current;
    const st = store.getState();
    const targetEl = e.target as HTMLElement;
    const portAttr = targetEl.getAttribute('data-port');
    const focused = tabStop !== null && sc.nodes.has(tabStop) ? tabStop : null;
    const arrows: Readonly<Record<string, readonly [number, number]>> = {
      ArrowLeft: [-1, 0],
      ArrowRight: [1, 0],
      ArrowUp: [0, -1],
      ArrowDown: [0, 1],
    };
    const dir = arrows[e.key];
    if (dir !== undefined && e.shiftKey && !e.altKey && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      if (ro !== null || st.selection.nodes.size === 0) return;
      const stepPx = st.snap ? st.gridPx : 1;
      const it = st.interaction;
      const base = it.kind === 'drag-nodes' && it.startX === -1 ? it : null;
      const nodes = [...st.selection.nodes];
      st.setInteraction({
        kind: 'drag-nodes',
        nodes,
        anchor: nodes[0] ?? '',
        startX: -1,
        startY: -1,
        moved: true,
        plainClick: false,
        dx: (base?.dx ?? 0) + dir[0] * stepPx,
        dy: (base?.dy ?? 0) + dir[1] * stepPx,
        duplicate: false,
      });
      return;
    }
    if (dir !== undefined && !e.altKey && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      const from = focused ?? st.selection.primary;
      const fromRect = from === null ? null : nodeRect(sc, from);
      if (fromRect === null) {
        const first = [...sc.nodes.keys()][0];
        if (first !== undefined) focusNode(first);
        return;
      }
      const cx = fromRect.x + fromRect.w / 2;
      const cy = fromRect.y + fromRect.h / 2;
      let best: { id: EntityId; score: number } | null = null;
      for (const id of sc.nodes.keys()) {
        if (id === from) continue;
        const r = nodeRect(sc, id);
        if (r === null) continue;
        const dx = r.x + r.w / 2 - cx;
        const dy = r.y + r.h / 2 - cy;
        const along = dx * dir[0] + dy * dir[1];
        if (along <= 1) continue;
        const across = Math.abs(dx * dir[1] - dy * dir[0]);
        const score = along + across * 2;
        if (best === null || score < best.score) best = { id, score };
      }
      if (best !== null) focusNode(best.id);
      return;
    }
    if ((e.key === '[' || e.key === ']') && focused !== null) {
      e.preventDefault();
      const g = sc.geometry.get(focused);
      if (g === undefined) return;
      const all = [...g.inputs, ...g.params, ...g.outputs];
      if (all.length === 0) return;
      const cur = portAttr === null ? -1 : all.findIndex((a) => portAttr === `${focused}|${a.port.dir}|${a.port.key}`);
      const next = all[(cur + (e.key === ']' ? 1 : -1) + all.length) % all.length];
      if (next === undefined) return;
      rootRef.current
        ?.querySelector<HTMLElement>(`[data-port="${CSS.escape(`${focused}|${next.port.dir}|${next.port.key}`)}"]`)
        ?.focus({ preventScroll: true });
      return;
    }
    if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && !e.altKey) {
      if (portAttr !== null) {
        e.preventDefault();
        const [node, d, ...rest] = portAttr.split('|');
        const k = rest.join('|');
        if (node === undefined || (d !== 'in' && d !== 'out' && d !== 'param')) return;
        if (ro !== null) {
          services.toasts.push({ severity: 'info', message: ro, key: 'graph:refused' });
          return;
        }
        const n = sc.nodes.get(node);
        const g = sc.geometry.get(node);
        if (n === undefined || g === undefined) return;
        const at: readonly [number, number] =
          d === 'out' ? [n.pos[0] + g.w + 80, n.pos[1]] : [n.pos[0] - 300, n.pos[1]];
        // Like Tab: the nearest free spot to that point, never on top of a card (C1 §6.2).
        openPaletteFree(at, { node, port: { dir: d, key: k } });
        return;
      }
      if (focused !== null && targetEl.getAttribute('data-node') === focused) {
        e.preventDefault();
        const n = sc.nodes.get(focused);
        if (n?.subgraph !== null && n !== undefined) enterHost(services, store, latest.current.read.graph, focused);
        else st.select({ nodes: [focused] }, 'replace', focused);
        return;
      }
      // Enter on the canvas itself acts on the primary selection: a selected subgraph host opens.
      const primary = st.selection.primary;
      const host = primary === null ? undefined : sc.nodes.get(primary);
      if (targetEl === rootRef.current && primary !== null && host !== undefined && host.subgraph !== null) {
        e.preventDefault();
        enterHost(services, store, latest.current.read.graph, primary);
        return;
      }
    }
    if (e.key === 'Tab' && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
      if (ro !== null) return;
      e.preventDefault();
      const id = focused ?? st.selection.primary;
      const n = id === null ? undefined : sc.nodes.get(id);
      const g = id === null ? undefined : sc.geometry.get(id);
      if (id === null || n === undefined || g === undefined) {
        openPaletteFree(null, null);
        return;
      }
      const out = g.outputs[0];
      openPaletteFree([n.pos[0] + g.w + 80, n.pos[1]], out === undefined ? null : { node: id, port: out.port });
    }
  };

  const onKeyUp = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (e.key === ' ') spaceDown.current = false;
    if (e.key === 'Shift' || e.key.startsWith('Arrow')) nudgeCommit();
  };

  const onFocusCapture = (e: React.FocusEvent<HTMLDivElement>): void => {
    const id = (e.target as HTMLElement).getAttribute('data-node');
    if (id !== null) setTabStop(id);
  };

  // ------------------------------------------------------------------ render

  const onToggleBypass = useCallback(
    (node: EntityId, bypass: boolean): void => {
      void send([{ kind: 'set_bypass', node, bypass }], bypass ? 'Bypass node' : 'Enable node');
    },
    [send],
  );

  const confirmOffer = (o: Offer): void => {
    setOffer(null);
    const a = anchor(o.from);
    const b = anchor(o.to);
    const id = newUlid();
    const mid: readonly [number, number] =
      a === null || b === null ? [0, 0] : [Math.round((a[0] + b[0]) / 2 - 84), Math.round((a[1] + b[1]) / 2 - 30)];
    const edits: LocalEdit[] = [
      ...(o.replacing === null ? [] : [{ kind: 'disconnect', edge: o.replacing } as const]),
      { kind: 'add_node', node: nodeJson({ id, ty: o.nodeType, pos: mid }) },
      { kind: 'connect', edge: { id: newUlid(), from: o.from, to: { node: id, port: { dir: 'in', key: o.inPort } } } },
      { kind: 'connect', edge: { id: newUlid(), from: { node: id, port: { dir: 'out', key: o.outPort } }, to: o.to } },
    ];
    void send(edits, `Insert ${o.label}`);
  };

  const graphName = read.graph.name;
  const tabStopId = tabStop !== null && scene.nodes.has(tabStop) ? tabStop : (visible[0] ?? null);
  const marquee =
    interaction.kind === 'marquee' && overlayViewport !== null ? marqueeRect(interaction, overlayViewport) : null;
  const cut =
    interaction.kind === 'cut-wires' && overlayViewport !== null
      ? interaction.points.map((p) => worldToScreen(overlayViewport, p[0], p[1]))
      : null;
  const inspected = inspecting === null ? undefined : read.graph.edges.get(inspecting);
  const dropKind = interaction.kind === 'drag-wire' ? interaction.over?.drop.kind : undefined;

  return (
    <div
      ref={rootRef}
      className={css.canvas}
      role="application"
      aria-roledescription="graph canvas"
      aria-label={`Graph ${graphName}`}
      aria-describedby={helpId}
      tabIndex={-1}
      data-interaction={interaction.kind}
      data-lod={lod}
      data-drop={dropKind}
      data-testid="graph-canvas"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onPointerLeave={() => {
        if (store.getState().interaction.kind === 'idle') store.getState().setHover(null, null, performance.now());
      }}
      onDoubleClick={onDoubleClick}
      onKeyDown={onKeyDown}
      onKeyUp={onKeyUp}
      onFocusCapture={onFocusCapture}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes(NODE_TYPE_MIME) && readOnlyReason === null) {
          e.preventDefault();
          e.dataTransfer.dropEffect = 'copy';
        }
      }}
      onDrop={(e) => {
        const ty = e.dataTransfer.getData(NODE_TYPE_MIME);
        if (ty === '' || readOnlyReason !== null) return;
        e.preventDefault();
        const [sx, sy] = local(e);
        const [wx, wy] = screenToWorld(store.getState().viewport, sx, sy);
        const id = newUlid();
        const label = catalogue.get(ty)?.label ?? ty;
        void send(
          [{ kind: 'add_node', node: nodeJson({ id, ty, pos: [Math.round(wx), Math.round(wy)] }) }],
          `Add ${label}`,
        ).then((ok) => {
          if (ok) store.getState().select({ nodes: [id] }, 'replace', id);
        });
        store.getState().closePalette();
      }}
    >
      <p id={helpId} className={css.help}>
        Arrow keys move between nodes, Shift+arrows nudge the selection, [ and ] cycle ports, Enter on a port adds a
        connected node, Enter on a node opens it, Tab adds a node, Delete removes the selection, F frames it.
        {readOnlyReason === null ? '' : ` Read-only: ${readOnlyReason}`}
      </p>
      <div ref={gridMotionRef} className={css.gridMotion} aria-hidden="true" />
      <div ref={wiresRef} className={css.wires} aria-hidden="true" />
      <NodeLayer
        graphId={target.root}
        scene={scene}
        catalogue={catalogue}
        types={types}
        diagnostics={diagnostics}
        visible={visible}
        extent={extent}
        lod={lod}
        readOnly={readOnly}
        ref={nodeLayerRef}
        selected={selection.nodes}
        primary={selection.primary}
        drag={dragMemo}
        drops={drops}
        tabStop={tabStopId}
        pinned={pinned}
        busy={taps.busyReason}
        perf={perf}
        onToggleBypass={onToggleBypass}
      >
        {paletteGhost !== null && <GhostNode {...paletteGhost} />}
      </NodeLayer>
      <ConverterGlyphOverlay
        glyphs={glyphs}
        viewport={viewportSource}
        size={size}
        preview={previewGlyph}
        onOpen={setInspecting}
        menu={glyphMenu}
        perf={edgePerf}
      />
      <div className={css.overlay} aria-hidden="true">
        {marquee !== null && (
          <div
            className={css.marquee}
            style={{ left: marquee.x, top: marquee.y, width: marquee.w, height: marquee.h }}
          />
        )}
        {cut !== null && (
          <svg className={css.cutPath}>
            <polyline points={cut.map((p) => `${String(p[0])},${String(p[1])}`).join(' ')} />
          </svg>
        )}
      </div>
      {scene.nodes.size === 0 && (
        <div className={css.empty}>
          <div className={css.emptyInner}>
            <span>This graph has no nodes yet.</span>
            {readOnlyReason === null && (
              <span>
                Double-click the canvas or press <kbd className={css.kbd}>Tab</kbd> to add one.
              </span>
            )}
          </div>
        </div>
      )}
      {offer !== null && (
        <div
          className={css.offer}
          role="dialog"
          aria-label={`Insert converter ${offer.label}`}
          style={{ left: offer.x, top: offer.y }}
          onPointerDown={(e) => {
            e.stopPropagation();
          }}
        >
          <span className={css.offerText}>These types need a converter: {offer.label}.</span>
          <div className={css.offerActions}>
            <button
              type="button"
              className={css.toolButton}
              autoFocus
              onClick={() => {
                confirmOffer(offer);
              }}
            >
              Insert {offer.label}
            </button>
            <button
              type="button"
              className={css.toolButton}
              onClick={() => {
                setOffer(null);
                rootRef.current?.focus();
              }}
            >
              Cancel
            </button>
          </div>
        </div>
      )}
      <div
        className={css.toolbar}
        role="toolbar"
        aria-label="Canvas view"
        onPointerDown={(e) => {
          e.stopPropagation();
        }}
        onDoubleClick={(e) => {
          e.stopPropagation();
        }}
      >
        <button
          type="button"
          className={css.toolButton}
          aria-label="Zoom out"
          onClick={() => {
            const st = store.getState();
            st.setViewport(zoomAt(st.viewport, 1 / 1.25, size.w / 2, size.h / 2), performance.now());
          }}
        >
          −
        </button>
        <ZoomReadout store={store} />
        <button
          type="button"
          className={css.toolButton}
          aria-label="Zoom in"
          onClick={() => {
            const st = store.getState();
            st.setViewport(zoomAt(st.viewport, 1.25, size.w / 2, size.h / 2), performance.now());
          }}
        >
          +
        </button>
        <button
          type="button"
          className={css.toolButton}
          title="Frame all (Shift+F)"
          onClick={() => {
            emitGraphEvent(store, { t: 'frame', what: 'all' });
          }}
        >
          Fit
        </button>
        <button
          type="button"
          className={css.toolButton}
          aria-pressed={snap}
          title="Snap to grid (Shift+S)"
          onClick={() => {
            store.getState().toggle('snap');
          }}
        >
          Snap
        </button>
        <button
          type="button"
          className={css.toolButton}
          aria-pressed={showMinimap}
          title="Minimap (M)"
          onClick={() => {
            store.getState().toggle('showMinimap');
          }}
        >
          Map
        </button>
        {working && (
          <span className={css.working} role="status">
            ◌ Working…
          </span>
        )}
      </div>
      {showMinimap && scene.nodes.size > 0 && (
        <div
          onPointerDown={(e) => {
            e.stopPropagation();
          }}
          onDoubleClick={(e) => {
            e.stopPropagation();
          }}
        >
          <Minimap
            yielded={minimapYields}
            blocks={blocks}
            bounds={index.bounds()}
            viewport={viewportSource}
            viewportSize={size}
            onNavigate={(x, y) => {
              const v = store.getState().viewport;
              store
                .getState()
                .setViewport(
                  { x: x - size.w / 2 / v.zoom, y: y - size.h / 2 / v.zoom, zoom: v.zoom },
                  performance.now(),
                );
            }}
          />
        </div>
      )}
      {inspected !== undefined && (
        <EdgeInspector
          target={target}
          edge={inspected}
          onClose={() => {
            setInspecting(null);
            rootRef.current?.focus();
          }}
        />
      )}
    </div>
  );
}

/** Interactions that draw screen-space overlays from the viewport (marquee, cut line, dragged wire's glyph). */
function followsViewport(it: Interaction): boolean {
  return it.kind === 'marquee' || it.kind === 'cut-wires' || it.kind === 'drag-wire';
}

/** The zoom percentage: re-renders only itself, and only when the rounded percentage changes. */
function ZoomReadout({ store }: { readonly store: ReturnType<typeof graphStoreFor> }): ReactElement {
  const percent = useStore(store, (s) => Math.round(s.viewport.zoom * 100));
  return (
    <span className={css.zoomReadout} aria-live="polite" aria-label={`Zoom ${String(percent)} percent`}>
      {percent}%
    </span>
  );
}

function marqueeRect(m: Extract<Interaction, { kind: 'marquee' }>, v: { x: number; y: number; zoom: number }): Rect {
  const [x0, y0] = worldToScreen(v, m.x0, m.y0);
  const [x1, y1] = worldToScreen(v, m.x1, m.y1);
  return { x: Math.min(x0, x1), y: Math.min(y0, y1), w: Math.abs(x1 - x0), h: Math.abs(y1 - y0) };
}
