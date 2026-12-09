/**
 * The viewport canvas (07 §10): creates the viewport host (worker or main
 * thread), forwards pointer input, wires the preview data hook, routes picks
 * to selection / click-to-address, draws DOM overlays (gizmo handles, labels,
 * readout anchors) and the corner badges (effective stream params, stale,
 * blackout/freeze, "Preview restarting"). Accessible: focusable region with
 * a text alternative listing the visible props and the selection.
 *
 * Owner: stage agent.
 */

import { type KeyboardEvent, type PointerEvent, useEffect, useMemo, useRef, useState, type WheelEvent } from 'react';

import { clientColor, nameInitial, StatusChip, tokens } from '@/design';
import {
  defaultModel,
  MODEL_LABELS,
  namesOf,
  type PropModelType,
  type Transform3,
  uniqueName,
  type Vec3,
  propsOfPsus,
} from '@/model';
import { useOwnClientId, usePower, usePresence, useServices } from '@/shell';
import {
  type CameraState,
  cameraMatrices,
  DEFAULT_CAMERA,
  type PointerLike,
  presetView,
  project,
  rayAt,
  type ViewKind,
  type ViewportToMain,
} from '@/viewport';

import { AddressReadout } from '../output/AddressReadout';
import { type GizmoAxis, GizmoDrag, type GizmoMode } from './gizmo';
import { predictEmitters, worldMatrix } from './prediction';
import * as css from './stage.css';
import { onStageEvent } from './stageActions';
import { useStageDoc, useStageStoreApi, useStageUi, useViewportBus, useViewportBusState } from './stageContext';
import { applyStage, beginGesture, newEntityId, setTransforms, type StageGesture } from './stageEdits';
import { selectedProps, type StageSelItem } from './stageStore';
import { type DrawState, initialDraw, stepDraw } from './tools';
import { usePixelPreview } from './usePixelPreview';
import { useViewportHost } from './useViewportHost';
import { arrowheads, autoWiring, placeLabels, rangeCentroid, wirePath } from './stageOverlays';
import { centroid } from './xform';

export interface StageViewportProps {
  readonly label: string;
  /** Split view pane index (07 §9.1 2×2). */
  readonly pane?: 0 | 1 | 2 | 3;
  /** Model the place tool drops. */
  readonly placeModel?: PropModelType;
}

const PANE_VIEWS: readonly ViewKind[] = ['perspective', 'top', 'front', 'side'];
const CLICK_PX = 4;
type Slot = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9;

function pointer(
  e: PointerEvent<HTMLElement> | WheelEvent<HTMLElement>,
  type: PointerLike['type'],
  rect: DOMRect,
): PointerLike {
  return {
    type,
    x: e.clientX - rect.left,
    y: e.clientY - rect.top,
    buttons: 'buttons' in e ? e.buttons : 0,
    shift: e.shiftKey,
    alt: e.altKey,
    ctrl: e.ctrlKey || e.metaKey,
    deltaY: 'deltaY' in e ? e.deltaY : 0,
  };
}

/** World point under the cursor on the drawing plane (XY wall; XZ floor in top view). */
export function drawPlanePoint(cam: CameraState, ndcX: number, ndcY: number, aspect: number): Vec3 | null {
  const m = cameraMatrices(cam, aspect, 'neg_one_to_one');
  const { origin, dir } = rayAt(m, ndcX, ndcY, 'neg_one_to_one');
  const axis = cam.kind === 'top' ? 1 : cam.kind === 'side' ? 0 : 2;
  const d = dir[axis];
  if (Math.abs(d) < 1e-9) return null;
  const t = -origin[axis] / d;
  if (t < 0) return null;
  return [origin[0] + dir[0] * t, origin[1] + dir[1] * t, origin[2] + dir[2] * t];
}

interface GizmoState {
  readonly drag: GizmoDrag;
  readonly gesture: StageGesture | null;
  readonly x: number;
  readonly y: number;
  readonly axisPx: readonly [number, number];
  readonly mode: GizmoMode;
}

export function StageViewport({ label, pane = 0, placeModel = 'Line' }: StageViewportProps) {
  const services = useServices();
  const doc = useStageDoc();
  const store = useStageStoreApi();
  const bus = useViewportBus();
  const busState = useViewportBusState();
  const primaryPane = pane === 0;
  const tool = useStageUi((s) => s.tool);
  const selection = useStageUi((s) => s.selection);
  const hoverItem = useStageUi((s) => s.hover);
  const colour = useStageUi((s) => s.colour);
  const exposure = useStageUi((s) => s.exposure);
  const showUnlit = useStageUi((s) => s.showUnlit);
  const bulbScale = useStageUi((s) => s.bulbScale);
  const snap = useStageUi((s) => s.snap);
  const gridM = useStageUi((s) => s.gridM);
  const angle = useStageUi((s) => s.angleSnapDeg);
  const walk = useStageUi((s) => s.walk);
  const bookmarks = useStageUi((s) => s.bookmarks);
  const showWiring = useStageUi((s) => s.showWiring);
  const power = usePower();
  const showLabels = useStageUi((s) => s.showLabels);
  const presence = usePresence();
  const ownClient = useOwnClientId();

  const container = useRef<HTMLDivElement | null>(null);
  const [camera, setCamera] = useState<CameraState>(() =>
    pane === 0 ? DEFAULT_CAMERA : presetView(PANE_VIEWS[pane] ?? 'front', { min: [-3, 0, -3], max: [3, 3, 3] }, 16 / 9),
  );
  const [size, setSize] = useState({ w: 1, h: 1 });
  const [hoverPixel, setHoverPixel] = useState<{ pixel: number; emitter: number } | null>(null);
  // Click-to-address (09 C.4): the last clicked pixel, answered by the engine (`patch.lookup`).
  const [addressed, setAddressed] = useState<{ pixel: number; emitter: number } | null>(null);
  const [marquee, setMarquee] = useState<{ x0: number; y0: number; x1: number; y1: number } | null>(null);
  const [draw, setDraw] = useState<DrawState>({ t: 'idle' });
  const [gizmo, setGizmo] = useState<GizmoState | null>(null);
  const [ready, setReady] = useState<string | null>(null);
  const [fault, setFault] = useState<string | null>(null);
  const down = useRef<{ x: number; y: number; button: number } | null>(null);
  const pickSeq = useRef(0);
  const pending = useRef(new Map<number, { shift: boolean; ctrl: boolean }>());
  const [typed, setTyped] = useState('');

  const propOfEmitter = useMemo(() => {
    const m = new Map<number, string>();
    for (const [p, e] of busState.emitterOfProp) m.set(e, p);
    return m;
  }, [busState.emitterOfProp]);

  const selectFromEmitters = (emitters: Iterable<number>, mode: 'replace' | 'add' | 'toggle'): void => {
    const items: StageSelItem[] = [];
    for (const e of emitters) {
      const p = propOfEmitter.get(e);
      if (p !== undefined) items.push({ k: 'prop', id: p });
    }
    if (items.length === 0 && mode === 'replace') store.getState().clearSelection();
    else store.getState().select(items, items[items.length - 1] ?? null, mode);
  };

  const onMessage = (msg: ViewportToMain): void => {
    switch (msg.t) {
      case 'ready':
        setReady(msg.backend);
        break;
      case 'camera':
        setCamera(msg.cam);
        if (primaryPane) bus.update({ camera: msg.cam });
        break;
      case 'hover': {
        setHoverPixel(msg.pixel === null || msg.emitter === null ? null : { pixel: msg.pixel, emitter: msg.emitter });
        const p = msg.emitter === null ? undefined : propOfEmitter.get(msg.emitter);
        store.getState().setHover(p === undefined ? null : { k: 'prop', id: p });
        break;
      }
      case 'picked': {
        const mods = pending.current.get(msg.id);
        pending.current.delete(msg.id);
        if (mods === undefined) break;
        setAddressed(msg.pixel === null || msg.emitter === null ? null : { pixel: msg.pixel, emitter: msg.emitter });
        selectFromEmitters(
          msg.emitter === null ? [] : [msg.emitter],
          mods.ctrl ? 'toggle' : mods.shift ? 'add' : 'replace',
        );
        break;
      }
      case 'pickedRect': {
        const mods = pending.current.get(msg.id);
        pending.current.delete(msg.id);
        if (mods !== undefined) selectFromEmitters(msg.emitters, mods.ctrl ? 'toggle' : mods.shift ? 'add' : 'replace');
        break;
      }
      case 'contextLost':
        setFault(msg.restoring ? 'Preview restarting' : 'Preview stopped: the graphics context was lost');
        break;
      case 'error':
        setFault(msg.message);
        break;
      case 'stats':
      case 'glassCopy':
      case 'pixelsDone':
      case 'geometryReady':
        break;
    }
  };

  const { host, error } = useViewportHost(container, {
    camera,
    canvasClass: css.canvas,
    label,
    onMessage,
  });
  const preview = usePixelPreview(host);

  // Pane 0 publishes its host for the inspectors / bookmarks; size tracking for overlays.
  useEffect(() => {
    if (!primaryPane) return;
    bus.update({ host });
    return () => {
      bus.update({ host: null });
    };
  }, [bus, host, primaryPane]);
  useEffect(() => {
    const el = container.current;
    if (el === null || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      const r = entries[0]?.contentRect;
      if (r !== undefined) setSize({ w: Math.max(1, r.width), h: Math.max(1, r.height) });
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, []);

  // Fixed view per split pane.
  useEffect(() => {
    if (host !== null && !primaryPane) host.send({ t: 'view', kind: PANE_VIEWS[pane] ?? 'front' });
  }, [host, pane, primaryPane]);

  // Stage events (views, framing) drive the primary pane.
  useEffect(() => {
    if (!primaryPane || host === null) return;
    return onStageEvent(store, (ev) => {
      if (ev.t === 'view') host.send({ t: 'view', kind: ev.kind });
      else if (ev.t === 'frame') host.send({ t: 'frame', what: ev.what });
    });
  }, [host, primaryPane, store]);

  // Render mode.
  useEffect(() => {
    host?.send({ t: 'mode', colour, exposure, showUnlit, bulbScale, showScenery: true });
  }, [host, colour, exposure, showUnlit, bulbScale]);

  // Overlays: selection, hover, walk.
  const selProps = selectedProps(selection);
  const selKey = selProps.join('\n');
  useEffect(() => {
    if (host === null) return;
    host.send({ t: 'overlay', layer: 'selection', ranges: bus.rangesOf(selKey === '' ? [] : selKey.split('\n')) });
  }, [host, bus, selKey, busState.ranges, busState.emitterOfProp]);
  const hoverProp = hoverItem?.k === 'prop' ? hoverItem.id : null;
  useEffect(() => {
    if (host === null) return;
    host.send({ t: 'overlay', layer: 'hover', ranges: bus.rangesOf(hoverProp === null ? [] : [hoverProp]) });
  }, [host, bus, hoverProp, busState.ranges]);
  useEffect(() => {
    if (host === null) return;
    const e = walk === null ? undefined : busState.emitterOfProp.get(walk.prop);
    const r = e === undefined ? undefined : busState.ranges[e];
    const ranges =
      walk === null || r === undefined
        ? new Uint32Array(0)
        : Uint32Array.of(r.first + walk.node, r.first + walk.node + 1);
    host.send({ t: 'overlay', layer: 'walk', ranges });
  }, [host, walk, busState.ranges, busState.emitterOfProp]);

  // New engine geometry supersedes gizmo predictions.
  useEffect(() => {
    host?.send({ t: 'clearEmitterTransforms' });
  }, [host, busState.geometry]);

  // Tool changes reset the draw state machine.
  const [drawKey, setDrawKey] = useState(`${tool}|${placeModel}`);
  if (drawKey !== `${tool}|${placeModel}`) {
    setDrawKey(`${tool}|${placeModel}`);
    setDraw(initialDraw(tool, defaultModel(placeModel)));
  }

  const aspect = size.w / size.h;
  const rect = (): DOMRect => container.current?.getBoundingClientRect() ?? new DOMRect(0, 0, size.w, size.h);
  const ndc = (x: number, y: number): readonly [number, number] => [(x / size.w) * 2 - 1, 1 - (y / size.h) * 2];
  const toScreen = (p: Vec3): readonly [number, number] | null => {
    const m = cameraMatrices(camera, aspect, 'neg_one_to_one');
    const q = project(m.viewProj, p[0], p[1], p[2]);
    return q === null ? null : [((q[0] + 1) / 2) * size.w, ((1 - q[1]) / 2) * size.h];
  };

  const isDrawTool = tool === 'place' || tool === 'polyline' || tool === 'matrix' || tool === 'measure';
  const isGizmoTool = tool === 'move' || tool === 'rotate' || tool === 'scale';

  const drawStep = (ev: Parameters<typeof stepDraw>[1]): void => {
    const state = draw.t === 'idle' ? initialDraw(tool, defaultModel(placeModel)) : draw;
    const res = stepDraw(state, ev, { gridM, on: snap });
    setDraw(res.state);
    if (res.create !== null) {
      const id = newEntityId();
      const prop = { ...res.create, id, name: uniqueName(res.create.name, namesOf(doc.props)) };
      void applyStage(services, [{ op: 'add_prop', prop }], `Add ${prop.name}`).then((ok) => {
        if (ok) store.getState().select([{ k: 'prop', id }], { k: 'prop', id }, 'replace');
      });
    }
  };

  // Gizmo anchor: centroid of the selected (unlocked) props.
  const gizmoProps = selProps.filter((p) => doc.props[p]?.locked === false);
  const anchor: Vec3 | null =
    isGizmoTool && gizmoProps.length > 0
      ? centroid(
          gizmoProps.map((p) => {
            const w = worldMatrix(doc, p);
            return {
              translation: [w[12] ?? 0, w[13] ?? 0, w[14] ?? 0],
              rotation: [0, 0, 0, 1],
              scale: [1, 1, 1],
            } satisfies Transform3;
          }),
        )
      : null;
  const anchorPx = anchor === null ? null : toScreen(anchor);

  const startGizmo = (e: PointerEvent<SVGElement>, mode: GizmoMode, axis: GizmoAxis): void => {
    if (anchor === null || anchorPx === null) return;
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    const unit: Vec3 = axis === 'x' ? [1, 0, 0] : axis === 'y' ? [0, 1, 0] : axis === 'z' ? [0, 0, 1] : [1, 0, 0];
    const tip = toScreen([anchor[0] + unit[0], anchor[1] + unit[1], anchor[2] + unit[2]]);
    const axisPx: readonly [number, number] = tip === null ? [80, 0] : [tip[0] - anchorPx[0], tip[1] - anchorPx[1]];
    const start: readonly Transform3[] = gizmoProps.map(
      (p) => doc.props[p]?.transform ?? { translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
    );
    const gesture = beginGesture(services);
    const label = mode === 'move' ? 'Move' : mode === 'rotate' ? 'Rotate' : 'Scale';
    const drag = new GizmoDrag(
      { mode, axis, props: gizmoProps, start, gridM, angleDeg: angle },
      {
        predict: (props, transforms) => {
          for (const p of predictEmitters(doc, busState.emitterOfProp, props, transforms))
            host?.send({ t: 'emitterTransform', emitter: p.emitter, mat4: p.mat4 });
        },
        send: async (props, transforms, final) => {
          await setTransforms(services, props, transforms, label, gesture?.group);
          if (final) await gesture?.end(true);
        },
        abort: async () => {
          await setTransforms(services, gizmoProps, start, label, gesture?.group);
          await gesture?.end(false);
          host?.send({ t: 'clearEmitterTransforms' });
        },
      },
      () => performance.now(),
    );
    setTyped('');
    setGizmo({ drag, gesture, x: e.clientX, y: e.clientY, axisPx, mode });
  };

  const moveGizmo = (e: PointerEvent<SVGElement>): void => {
    if (gizmo === null) return;
    const dx = e.clientX - gizmo.x;
    const dy = e.clientY - gizmo.y;
    const snapOn = snap !== e.shiftKey;
    if (gizmo.mode === 'move') {
      const [ax, ay] = gizmo.axisPx;
      const len2 = Math.max(1e-6, ax * ax + ay * ay);
      const m = (dx * ax + dy * ay) / len2;
      const d = gizmo.drag;
      // Metres along the dragged axis (constrained by the drag itself).
      d.move([m, m, m], snapOn);
    } else if (gizmo.mode === 'rotate') gizmo.drag.move([dx * 0.5, 0, 0], snapOn);
    else gizmo.drag.move([Math.max(0.01, 1 + (dx - dy) / 200), 0, 0], snapOn);
  };

  const endGizmo = (): void => {
    if (gizmo === null) return;
    void gizmo.drag.end();
    setGizmo(null);
  };

  const onPointerDown = (e: PointerEvent<HTMLDivElement>): void => {
    container.current?.focus({ preventScroll: true });
    const r = rect();
    const p = pointer(e, 'down', r);
    host?.send({ t: 'input', ev: p });
    if (e.button !== 0 || e.altKey) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    down.current = { x: p.x, y: p.y, button: e.button };
  };

  const onPointerMove = (e: PointerEvent<HTMLDivElement>): void => {
    const r = rect();
    const p = pointer(e, 'move', r);
    host?.send({ t: 'input', ev: p });
    if (isDrawTool) {
      const [nx, ny] = ndc(p.x, p.y);
      const at = drawPlanePoint(camera, nx, ny, aspect);
      if (at !== null && draw.t !== 'idle') drawStep({ t: 'move', at });
    }
    const d = down.current;
    if (d !== null && !isDrawTool && Math.hypot(p.x - d.x, p.y - d.y) > CLICK_PX)
      setMarquee({ x0: d.x, y0: d.y, x1: p.x, y1: p.y });
  };

  const onPointerUp = (e: PointerEvent<HTMLDivElement>): void => {
    const r = rect();
    const p = pointer(e, 'up', r);
    host?.send({ t: 'input', ev: p });
    const d = down.current;
    down.current = null;
    if (d === null) return;
    const mods = { shift: e.shiftKey, ctrl: e.ctrlKey || e.metaKey };
    if (isDrawTool) {
      const [nx, ny] = ndc(p.x, p.y);
      const at = drawPlanePoint(camera, nx, ny, aspect);
      if (at !== null) drawStep({ t: 'click', at });
      return;
    }
    if (marquee !== null) {
      const id = ++pickSeq.current;
      pending.current.set(id, mods);
      host?.send({ t: 'pickRect', id, x0: marquee.x0, y0: marquee.y0, x1: marquee.x1, y1: marquee.y1 });
      setMarquee(null);
      return;
    }
    const id = ++pickSeq.current;
    pending.current.set(id, mods);
    host?.send({ t: 'pick', id, x: p.x, y: p.y });
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
    if (gizmo !== null) {
      if (e.key === 'Escape') {
        e.preventDefault();
        void gizmo.drag.cancel();
        setGizmo(null);
      } else if (/^[0-9.,-]$/.test(e.key)) {
        e.preventDefault();
        setTyped((t) => t + e.key);
      } else if (e.key === 'Enter' && typed !== '') {
        e.preventDefault();
        gizmo.drag.typeValue(typed);
        endGizmo();
      }
      return;
    }
    if (isDrawTool && draw.t !== 'idle') {
      const ev =
        e.key === 'Enter' ? 'enter' : e.key === 'Escape' ? 'escape' : e.key === 'Backspace' ? 'backspace' : null;
      if (ev !== null) {
        e.preventDefault();
        drawStep({ t: ev });
        return;
      }
    }
    if (/^[1-9]$/.test(e.key) && !e.altKey && !e.shiftKey) {
      const slot = Number(e.key) as Slot;
      e.preventDefault();
      if (e.ctrlKey || e.metaKey) {
        store.getState().saveBookmark(slot, camera);
        services.toasts.push({
          severity: 'info',
          message: `Saved camera bookmark ${String(slot)}.`,
          key: 'stage:bookmark',
        });
      } else {
        const cam = bookmarks[slot];
        if (cam !== undefined) host?.send({ t: 'camera', cam, animateMs: 200 });
      }
      return;
    }
    // Keyboard camera: arrows orbit, Shift+arrows pan, +/- zoom (07 §22.1 keyboard paths).
    const step =
      e.key === 'ArrowLeft'
        ? [-20, 0]
        : e.key === 'ArrowRight'
          ? [20, 0]
          : e.key === 'ArrowUp'
            ? [0, -20]
            : e.key === 'ArrowDown'
              ? [0, 20]
              : null;
    if (step !== null && host !== null) {
      e.preventDefault();
      const cx = size.w / 2;
      const cy = size.h / 2;
      const base = { shift: e.shiftKey, alt: !e.shiftKey, ctrl: false, deltaY: 0 };
      const buttons = e.shiftKey ? 4 : 1;
      host.send({ t: 'input', ev: { type: 'down', x: cx, y: cy, buttons, ...base } });
      host.send({ t: 'input', ev: { type: 'move', x: cx + (step[0] ?? 0), y: cy + (step[1] ?? 0), buttons, ...base } });
      host.send({
        t: 'input',
        ev: { type: 'up', x: cx + (step[0] ?? 0), y: cy + (step[1] ?? 0), buttons: 0, ...base },
      });
    } else if ((e.key === '+' || e.key === '=' || e.key === '-') && host !== null) {
      e.preventDefault();
      host.send({
        t: 'input',
        ev: {
          type: 'wheel',
          x: size.w / 2,
          y: size.h / 2,
          buttons: 0,
          shift: false,
          alt: false,
          ctrl: false,
          deltaY: e.key === '-' ? 120 : -120,
        },
      });
    }
  };

  const names = selProps.map((p) => doc.props[p]?.name ?? p);
  const propCount = Object.keys(doc.props).length;
  const hoverText = (() => {
    if (hoverPixel === null) return null;
    const p = propOfEmitter.get(hoverPixel.emitter);
    const r = busState.ranges[hoverPixel.emitter];
    const prop = p === undefined ? undefined : doc.props[p];
    if (prop === undefined || r === undefined) return `Pixel ${String(hoverPixel.pixel + 1)}`;
    return `${prop.name} · node ${String(hoverPixel.pixel - r.first + 1)} · pixel ${String(hoverPixel.pixel + 1)}`;
  })();
  const status = error !== null ? 'unavailable' : preview.status;
  const draft =
    draw.t === 'polyline'
      ? draw.points
      : draw.t === 'matrix' && draw.from !== null
        ? [draw.from, draw.to ?? draw.from]
        : draw.t === 'measure' && draw.a !== null
          ? [draw.a, draw.b ?? draw.a]
          : [];
  const draftPx = draft.map(toScreen).filter((q): q is readonly [number, number] => q !== null);
  // Wiring visualizer (07 §9.5, Shift+W): the wire path of each selected prop, IN and END markers.
  const geom = busState.geometry;
  const wires =
    (showWiring || autoWiring(selProps, doc.props)) && geom !== null
      ? selProps.flatMap((p) => {
          const e = busState.emitterOfProp.get(p);
          const r = e === undefined ? undefined : busState.ranges[e];
          if (r === undefined) return [];
          const px = wirePath(geom, r)
            .map(toScreen)
            .filter((q): q is readonly [number, number] => q !== null);
          return px.length === 0
            ? []
            : [{ prop: p, px, points: px.map((q) => `${q[0].toFixed(1)},${q[1].toFixed(1)}`).join(' ') }];
        })
      : [];
  // Power-limited props (07 §25.3, §17 `PowerLimiting`): in the output-faithful preview, an amber
  // outline around the props whose PSU limits now or has sustained limiting.
  const limitingPsus = new Set([...power.issues, ...power.meters.filter((m) => m.limiting).map((m) => m.psu)]);
  const powerOutlines =
    colour === 'output' && geom !== null && limitingPsus.size > 0
      ? [...propsOfPsus(doc, power.model.zones, limitingPsus)].flatMap((p) => {
          const e = busState.emitterOfProp.get(p);
          const r = e === undefined ? undefined : busState.ranges[e];
          if (r === undefined) return [];
          const px = wirePath(geom, r)
            .map(toScreen)
            .filter((q): q is readonly [number, number] => q !== null);
          if (px.length === 0) return [];
          const xs = px.map((q) => q[0]);
          const ys = px.map((q) => q[1]);
          const pad = 8;
          const x = Math.min(...xs) - pad;
          const y = Math.min(...ys) - pad;
          return [{ prop: p, x, y, w: Math.max(...xs) + pad - x, h: Math.max(...ys) + pad - y }];
        })
      : [];
  // Prop-name labels (07 §10.6, N): anchored at the centroid of each prop's pixels.
  const labels =
    showLabels && geom !== null
      ? Object.values(doc.props).flatMap((prop) => {
          const e = busState.emitterOfProp.get(prop.id);
          const r = e === undefined ? undefined : busState.ranges[e];
          const c = r === undefined ? null : rangeCentroid(geom, r);
          const q = c === null ? null : toScreen(c);
          return q === null ? [] : [{ id: prop.id, name: prop.name, q, size: r?.len ?? 0 }];
        })
      : [];
  // Other clients' selections (07 §6.3 presence): a ring in the client's colour with its initial.
  const others =
    geom === null
      ? []
      : presence
          .filter((c) => c.client !== ownClient)
          .flatMap((c) =>
            c.selection.flatMap((sel) => {
              if (typeof sel !== 'object' || sel === null) return [];
              const r0 = sel as { k?: unknown; id?: unknown };
              if (r0.k !== 'prop' || typeof r0.id !== 'string') return [];
              const e = busState.emitterOfProp.get(r0.id);
              const r = e === undefined ? undefined : busState.ranges[e];
              const ctr = r === undefined ? null : rangeCentroid(geom, r);
              const q = ctr === null ? null : toScreen(ctr);
              return q === null ? [] : [{ key: `${String(c.client)}:${r0.id}`, q, client: c.client, name: c.name }];
            }),
          );
  // Greedy collision avoidance (W12): overlapped labels hide; hovering a prop brings its label back.
  const shownLabels = placeLabels(
    labels.map((l) => ({
      id: l.id,
      x: l.q[0],
      y: l.q[1] - 10,
      text: l.name,
      selected: selProps.includes(l.id),
      hovered: hoverProp === l.id,
      size: l.size,
    })),
  );
  const measure =
    draw.t === 'measure' && draw.a !== null && draw.b !== null
      ? Math.hypot(draw.b[0] - draw.a[0], draw.b[1] - draw.a[1], draw.b[2] - draw.a[2])
      : null;

  const axes: readonly { axis: 'x' | 'y' | 'z'; colour: string; dir: Vec3 }[] = [
    { axis: 'x', colour: tokens.color.state.error, dir: [1, 0, 0] },
    { axis: 'y', colour: tokens.color.state.ok, dir: [0, 1, 0] },
    { axis: 'z', colour: tokens.color.state.info, dir: [0, 0, 1] },
  ];

  return (
    <div
      ref={container}
      className={css.viewport}
      role="application"
      aria-roledescription="3D stage viewport"
      aria-label={label}
      aria-describedby={`${label}-desc`}
      tabIndex={0}
      data-tool={tool}
      data-topo={preview.topo ?? undefined}
      data-geom={preview.geom ?? undefined}
      style={{ cursor: isDrawTool ? 'crosshair' : undefined }}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerLeave={(e) => {
        host?.send({ t: 'input', ev: pointer(e, 'leave', rect()) });
      }}
      onWheel={(e) => {
        host?.send({ t: 'input', ev: pointer(e, 'wheel', rect()) });
      }}
      onContextMenu={(e) => {
        e.preventDefault();
      }}
      onKeyDown={onKeyDown}
    >
      <p id={`${label}-desc`} className={css.srOnly}>
        {`${String(propCount)} props on stage. ${names.length === 0 ? 'Nothing selected.' : `Selected: ${names.join(', ')}.`} Drag to select, right-drag or arrow keys to orbit, Shift+arrows to pan, plus and minus to zoom, 1 to 9 to recall bookmarks.`}
      </p>
      <div className={css.overlay}>
        {marquee !== null && (
          <div
            className={css.marquee}
            style={{
              left: Math.min(marquee.x0, marquee.x1),
              top: Math.min(marquee.y0, marquee.y1),
              width: Math.abs(marquee.x1 - marquee.x0),
              height: Math.abs(marquee.y1 - marquee.y0),
            }}
          />
        )}
        <svg className={css.gizmo} width={size.w} height={size.h} onPointerMove={moveGizmo} onPointerUp={endGizmo}>
          {wires.map((w) => {
            const first = w.px[0];
            const last = w.px[w.px.length - 1];
            return (
              <g key={w.prop} data-wiring={w.prop} aria-hidden>
                <polyline className={css.wireHalo} points={w.points} />
                <polyline className={css.wirePath} points={w.points} />
                {arrowheads(w.px).map((pts, i) => (
                  <polygon key={i} className={css.wireArrow} points={pts} />
                ))}
                {first !== undefined && (
                  <g transform={`translate(${first[0].toFixed(1)} ${first[1].toFixed(1)})`}>
                    <circle r={5} fill={tokens.color.state.ok} />
                    <text className={css.wireMarker} x={8} y={4} fill={tokens.color.state.ok}>
                      IN
                    </text>
                  </g>
                )}
                {last !== undefined && w.px.length > 1 && (
                  <g transform={`translate(${last[0].toFixed(1)} ${last[1].toFixed(1)})`}>
                    <circle r={5} fill={tokens.color.state.error} />
                    <text className={css.wireMarker} x={8} y={4} fill={tokens.color.state.error}>
                      END
                    </text>
                  </g>
                )}
              </g>
            );
          })}
          {powerOutlines.map((o) => (
            <rect
              key={o.prop}
              data-testid="power-outline"
              data-prop={o.prop}
              aria-hidden
              x={o.x}
              y={o.y}
              width={o.w}
              height={o.h}
              rx={6}
              fill="none"
              stroke={tokens.color.state.warn}
              strokeWidth={2}
              strokeDasharray="6 3"
            />
          ))}
          {others.map((o) => (
            <g key={o.key} data-testid="presence-outline" aria-hidden>
              <circle cx={o.q[0]} cy={o.q[1]} r={14} fill="none" stroke={clientColor(o.client)} strokeWidth={2} />
              <text
                className={css.presenceInitial}
                x={o.q[0]}
                y={o.q[1] - 18}
                textAnchor="middle"
                fill={clientColor(o.client)}
              >
                {nameInitial(o.name)}
              </text>
            </g>
          ))}
          {labels
            .filter((l) => shownLabels.has(l.id))
            .map((l) => (
              <text key={l.id} className={css.propLabel} x={l.q[0]} y={l.q[1] - 10} textAnchor="middle" aria-hidden>
                {l.name}
              </text>
            ))}
          {draftPx.length > 1 && (
            <polyline
              points={draftPx.map((q) => `${q[0].toFixed(1)},${q[1].toFixed(1)}`).join(' ')}
              fill="none"
              stroke={tokens.color.accent.ui}
              strokeDasharray="4 3"
            />
          )}
          {draftPx.map((q, i) => (
            <circle key={i} cx={q[0]} cy={q[1]} r={3} fill={tokens.color.accent.ui} />
          ))}
          {anchorPx !== null && anchor !== null && (
            <g aria-label={`${tool} gizmo`}>
              {axes.map((a) => {
                const tip = toScreen([
                  anchor[0] + a.dir[0] * 0.5,
                  anchor[1] + a.dir[1] * 0.5,
                  anchor[2] + a.dir[2] * 0.5,
                ]);
                if (tip === null) return null;
                const len = Math.hypot(tip[0] - anchorPx[0], tip[1] - anchorPx[1]);
                const k = len < 1 ? 0 : 70 / len;
                const tx = anchorPx[0] + (tip[0] - anchorPx[0]) * k;
                const ty = anchorPx[1] + (tip[1] - anchorPx[1]) * k;
                return (
                  <g key={a.axis}>
                    <line x1={anchorPx[0]} y1={anchorPx[1]} x2={tx} y2={ty} stroke={a.colour} strokeWidth={2} />
                    <circle
                      className={css.gizmoHandle}
                      role="slider"
                      tabIndex={-1}
                      aria-label={`${tool} along ${a.axis.toUpperCase()}`}
                      aria-valuenow={0}
                      cx={tx}
                      cy={ty}
                      r={tool === 'rotate' ? 8 : 6}
                      fill={tool === 'rotate' ? 'none' : a.colour}
                      stroke={a.colour}
                      strokeWidth={2}
                      onPointerDown={(e) => {
                        startGizmo(
                          e,
                          tool === 'rotate' ? 'rotate' : tool === 'scale' ? 'scale' : 'move',
                          tool === 'scale' ? 'screen' : a.axis,
                        );
                      }}
                    />
                  </g>
                );
              })}
              <circle cx={anchorPx[0]} cy={anchorPx[1]} r={4} fill={tokens.color.text.primary} />
            </g>
          )}
        </svg>
      </div>
      <div className={css.overlayTopLeft}>
        <span className={css.chip}>
          {pane === 0 ? (camera.kind === 'perspective' ? 'Perspective' : camera.kind) : (PANE_VIEWS[pane] ?? '')}
        </span>
        {ready !== null && <span className={css.chip}>{ready === 'webgpu' ? 'WebGPU' : 'WebGL2'}</span>}
        {preview.effective !== '' && <span className={css.chip}>{preview.effective}</span>}
      </div>
      <div className={css.overlayTopRight}>
        {status === 'live' && <StatusChip state="ok" label="Live" lit />}
        {status === 'stale' && <StatusChip state="warn" label="Stale" />}
        {status === 'loading' && <StatusChip state="info" label="Loading layout" />}
        {status === 'unavailable' && <StatusChip state="warn" label="Preview unavailable" />}
        {fault !== null && <StatusChip state="error" label={fault} />}
      </div>
      <div className={css.overlayBottomLeft}>
        {hoverText !== null && <span className={css.chip}>{hoverText}</span>}
        {addressed !== null && (
          <span className={css.chip} role="region" aria-label="Pixel address">
            <AddressReadout emitter={addressed.emitter} pixel={addressed.pixel} />
          </span>
        )}
        {measure !== null && <span className={css.chip}>{`${measure.toFixed(3)} m`}</span>}
        {gizmo !== null && typed !== '' && <span className={css.chip}>{typed}</span>}
      </div>
      <div className={css.overlayBottomRight}>
        {preview.pixels > 0 && <span className={css.chip}>{`${preview.pixels.toLocaleString('en-US')} px`}</span>}
        {preview.stats !== null && <span className={css.chip}>{`${preview.stats.fps.toFixed(0)} fps`}</span>}
      </div>
      {propCount === 0 && (
        <div className={css.empty}>
          <p>
            The stage is empty. Pick the place tool (A) and click to drop a {MODEL_LABELS[placeModel].toLowerCase()},
            draw a polyline (D) or a matrix (M), or import a point list.
          </p>
        </div>
      )}
      {error !== null && propCount > 0 && <div className={css.empty}>3D preview unavailable: {error}</div>}
    </div>
  );
}
