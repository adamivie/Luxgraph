/**
 * `/__perf/stage` harness (docs/dev/M1c-frontend.md §7): mounts a real
 * viewport, uploads a deterministic synthetic stage (1 M pixels by default,
 * `?pixels=` overrides) and feeds it a moving plasma as decoded `pixels`
 * frames at 60 Hz from a timer, as the network-driven decimated preview
 * stream delivers them (independent of the display rate). The renderer's own stats are published on `data-*` attributes and
 * `window.__luxgraphPerf` for the Playwright perf test.
 *
 * `?engine=ws://…/ws&token=…` (M1c-A2 W13): the frames come from an engine
 * instead, through the app's real path — `EngineClient` and the net worker
 * (WebSocket, LXB1 reassembly) → the decode worker (LZ4, delta, rgb565) →
 * the viewport worker. The report then adds decoded frames per second, the
 * decode time per frame (07 §27.8) and the keyframe requests.
 *
 * Owner: stage agent (W13: studio owner).
 */

import { useCallback, useEffect, useRef, useState } from 'react';

import { memoryTokenStore } from '@/net';
import { createEngineConnection, createStudioStore, type EngineConnection } from '@/state';
import {
  type CameraState,
  gradientColours,
  syntheticColours,
  syntheticStage,
  type ViewportStats,
  type ViewportToMain,
} from '@/viewport';
import { PixelFormat } from '@/preview';

import * as s from './stage.css';
import { useViewportHost } from './useViewportHost';

/** Pre-rendered frames cycled through (copying is cheaper than shading 1 M pixels per frame on the main thread). */
const FRAME_RING = 8;
const DEFAULT_PIXELS = 1_000_000;
/** The preview stream's rate (07 §5.4: up to 60 Hz). */
const STREAM_HZ = 60;

const PERF_CAMERA: CameraState = {
  kind: 'perspective',
  eye: [6, 6, 24],
  target: [0, 4, 0],
  up: [0, 1, 0],
  fovDeg: 45,
  orthoHalfHeightM: 3,
};

/** Frames through the engine path (`?engine=`), per one-second window. */
interface DecodeReport {
  /** Decoded frames per second, one entry per window (newest last). */
  readonly fps: readonly number[];
  /** Mean decode time per frame in the last window that decoded frames, ms. */
  readonly decodeMs: number;
  readonly framesDecoded: number;
  /** `stream.update {force_keyframe}` requests the decoder raised. */
  readonly keyframeRequests: number;
  readonly decodeErrors: number;
}

/** Draw intervals kept for the report (about two minutes at 60 fps). */
const MAX_INTERVALS = 8192;

interface PerfReport {
  readonly pixels: number;
  readonly framesSent: number;
  readonly stats: ViewportStats | null;
  readonly samples: readonly number[];
  /** The viewport's draw-to-draw intervals, ms, oldest first (newest {@link MAX_INTERVALS}). */
  readonly intervals: readonly number[];
  /** Colour frames that reached the viewport so far. */
  readonly framesReceived: number;
  /** Arrival-to-draw latency per drawn colour frame, ms (newest {@link MAX_INTERVALS}). */
  readonly presentLatencies: readonly number[];
  /** Age of each colour frame superseded before it was drawn, ms (newest {@link MAX_INTERVALS}). */
  readonly supersededAges: readonly number[];
  /** Viewport frame-callback duration per drawn frame, ms (newest {@link MAX_INTERVALS}). */
  readonly frameWork: readonly number[];
  /** GPU time per measured frame, ms (newest {@link MAX_INTERVALS}; empty without timer queries). */
  readonly gpuFrames: readonly number[];
  /** Decode start → draw (excluding the wait for the display frame) per drawn frame, ms. */
  readonly decodeToDraw: readonly number[];
  /** GPU time per phase (bulbs, bloom, composite + overlays), ms (newest {@link MAX_INTERVALS}). */
  readonly gpuPhases: {
    readonly bulbs: readonly number[];
    readonly bloom: readonly number[];
    readonly composite: readonly number[];
  };
  /**
   * Bulb-pass draws by primitive since mount (point sprites or the quad fallback), and how
   * many sprite draws read position / colour as vertex attributes rather than from tables.
   */
  readonly bulbDraws: {
    readonly points: number;
    readonly quads: number;
    readonly attrPos: number;
    readonly attrCol: number;
  };
  readonly backend: string | null;
  readonly source: 'local' | 'engine';
  readonly decode: DecodeReport | null;
}

declare global {
  interface Window {
    __luxgraphPerf?: PerfReport;
    /** Frames fed so far, updated on every send. */
    __luxgraphFramesSent?: number;
    /** Diagnostics probe of the viewport (protocol `probe`; the GPU perf spec's bulb-pass split). */
    __luxgraphProbe?: (probe: 'vertex' | null) => void;
  }
}

/** `?pattern=gradient`: one static left-to-right gradient frame (the exit test 9 reference picture, used by goldens). */
function staticGradient(): boolean {
  return typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('pattern') === 'gradient';
}

/** `?engine=ws://…/ws&token=…`: stream from an engine instead of the local timer. */
function engineSource(): { readonly url: string; readonly token: string } | null {
  if (typeof window === 'undefined') return null;
  const q = new URLSearchParams(window.location.search);
  const url = q.get('engine');
  return url === null || !/^wss?:\/\//.test(url) ? null : { url, token: q.get('token') ?? '' };
}

/**
 * `?orbit=1` (GPU perf spec, docs/dev/PERF.md): the camera orbits the rig
 * continuously while the stream plays, so the viewport draws on every display
 * frame, not only when a new stream frame arrives — the renderer's own rate at
 * 1 M pixels, independent of the stream's delivery jitter.
 */
function orbitCamera(): boolean {
  return typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('orbit') === '1';
}

/** One leg of the orbit, ms (each leg animates to the next of {@link ORBIT_EYES}). */
const ORBIT_LEG_MS = 4000;
const ORBIT_EYES: readonly (readonly [number, number, number])[] = [
  [24, 8, 6],
  [6, 10, -24],
  [-24, 8, -6],
  [-6, 6, 24],
];

function pixelCount(): number {
  if (typeof window === 'undefined') return DEFAULT_PIXELS;
  const raw = new URLSearchParams(window.location.search).get('pixels');
  const n = raw === null ? Number.NaN : Number(raw);
  return Number.isFinite(n) && n >= 1 ? Math.min(4_000_000, Math.floor(n)) : DEFAULT_PIXELS;
}

export default function PerfStage(): React.JSX.Element {
  const box = useRef<HTMLDivElement | null>(null);
  const [pixels] = useState(pixelCount);
  const [gradient] = useState(staticGradient);
  const [engine] = useState(engineSource);
  const [orbit] = useState(orbitCamera);
  const [report, setReport] = useState<PerfReport>({
    pixels,
    framesSent: 0,
    stats: null,
    samples: [],
    intervals: [],
    framesReceived: 0,
    presentLatencies: [],
    supersededAges: [],
    frameWork: [],
    gpuFrames: [],
    decodeToDraw: [],
    gpuPhases: { bulbs: [], bloom: [], composite: [] },
    bulbDraws: { points: 0, quads: 0, attrPos: 0, attrCol: 0 },
    backend: null,
    source: engine === null ? 'local' : 'engine',
    decode: null,
  });
  const sent = useRef(0);

  const onMessage = useCallback((msg: ViewportToMain) => {
    if (msg.t === 'stats') {
      const stats = msg.stats;
      setReport((r) => ({
        ...r,
        stats,
        framesSent: sent.current,
        samples: [...r.samples, stats.fps].slice(-120),
        intervals: [...r.intervals, ...stats.frameIntervalsMs].slice(-MAX_INTERVALS),
        framesReceived: r.framesReceived + stats.framesReceived,
        presentLatencies: [...r.presentLatencies, ...stats.presentLatencyMs].slice(-MAX_INTERVALS),
        supersededAges: [...r.supersededAges, ...stats.supersededAgesMs].slice(-MAX_INTERVALS),
        frameWork: [...r.frameWork, ...stats.frameWorkMs].slice(-MAX_INTERVALS),
        gpuFrames: [...r.gpuFrames, ...stats.gpuFrameMs].slice(-MAX_INTERVALS),
        decodeToDraw: [...r.decodeToDraw, ...stats.decodeToDrawMs].slice(-MAX_INTERVALS),
        gpuPhases: {
          bulbs: [...r.gpuPhases.bulbs, ...stats.gpuPhaseMs.bulbs].slice(-MAX_INTERVALS),
          bloom: [...r.gpuPhases.bloom, ...stats.gpuPhaseMs.bloom].slice(-MAX_INTERVALS),
          composite: [...r.gpuPhases.composite, ...stats.gpuPhaseMs.composite].slice(-MAX_INTERVALS),
        },
        bulbDraws: {
          points: r.bulbDraws.points + stats.bulbDraws.points,
          quads: r.bulbDraws.quads + stats.bulbDraws.quads,
          attrPos: r.bulbDraws.attrPos + stats.bulbDraws.attrPos,
          attrCol: r.bulbDraws.attrCol + stats.bulbDraws.attrCol,
        },
      }));
    } else if (msg.t === 'ready') {
      const backend = msg.backend;
      setReport((r) => ({ ...r, backend }));
    }
  }, []);

  const { host, error } = useViewportHost(box, {
    camera: PERF_CAMERA,
    canvasClass: s.canvas,
    label: 'perf',
    onMessage,
    tier: 3,
  });

  useEffect(() => {
    window.__luxgraphPerf = report;
  }, [report]);

  useEffect(() => {
    if (host === null) return;
    window.__luxgraphProbe = (probe) => {
      host.send({ t: 'probe', probe });
    };
    return () => {
      delete window.__luxgraphProbe;
    };
  }, [host]);

  useEffect(() => {
    if (host === null || !orbit) return;
    let leg = 0;
    const next = (): void => {
      const eye = ORBIT_EYES[leg % ORBIT_EYES.length] ?? PERF_CAMERA.eye;
      host.send({ t: 'camera', cam: { ...PERF_CAMERA, eye: [eye[0], eye[1], eye[2]] }, animateMs: ORBIT_LEG_MS });
      leg += 1;
    };
    next();
    const timer = setInterval(next, ORBIT_LEG_MS);
    return () => {
      clearInterval(timer);
    };
  }, [host, orbit]);

  useEffect(() => {
    if (host === null) return;
    const stage = syntheticStage({ pixels, props: 24, seed: 7 });
    host.send({ t: 'geometry', topo: stage.topo, geom: stage.geom, lxpg: stage.lxpg.slice(0) });
    host.send({ t: 'frame', what: 'all' });
    host.send({ t: 'mode', colour: 'output', exposure: 1, showUnlit: false, bulbScale: 1, showScenery: true });
    if (engine !== null) return streamFromEngine(engine, host, sent, setReport);
    if (gradient) {
      const out = new Uint8Array(stage.len * 3);
      gradientColours(stage.len, out);
      host.send(
        {
          t: 'pixels',
          epoch: 1,
          format: 'rgb8',
          first: 0,
          count: stage.len,
          decimate: 1,
          data: out.buffer,
          stale: false,
        },
        [out.buffer],
      );
      sent.current = 1;
      return;
    }
    const ring: Uint8Array[] = [];
    for (let k = 0; k < FRAME_RING; k += 1) {
      const out = new Uint8Array(stage.len * 3);
      syntheticColours(stage.len, 1, k * 4, out);
      ring.push(out);
    }
    let n = 0;
    const tick = (): void => {
      const src = ring[n % FRAME_RING];
      if (src !== undefined) {
        const data = src.slice().buffer;
        host.send(
          { t: 'pixels', epoch: 1, format: 'rgb8', first: 0, count: stage.len, decimate: 1, data, stale: false },
          [data],
        );
      }
      n += 1;
      sent.current = n;
      window.__luxgraphFramesSent = n;
    };
    const timer = setInterval(tick, 1000 / STREAM_HZ);
    return () => {
      clearInterval(timer);
    };
  }, [host, pixels, gradient, engine]);

  const fps = report.stats?.fps ?? 0;
  return (
    <main className={s.perfRoot} aria-label="Stage renderer performance harness">
      <h1 className={s.srOnly}>Stage renderer performance</h1>
      <div ref={box} className={s.perfViewport} />
      <output
        className={s.perfReadout}
        aria-live="off"
        data-testid="perf-readout"
        data-fps={fps.toFixed(1)}
        data-points={report.stats?.points ?? 0}
        data-backend={report.backend ?? ''}
        data-source={report.source}
      >
        {error === null
          ? `${pixels.toLocaleString('en-US')} px · ${fps.toFixed(1)} fps · ${report.stats?.points.toLocaleString('en-US') ?? '0'} points · ${report.backend ?? 'starting'}${decodeText(report.decode)}`
          : `Viewport unavailable: ${error}`}
      </output>
    </main>
  );
}

function decodeText(d: DecodeReport | null): string {
  if (d === null) return '';
  return ` · decoded ${(d.fps.at(-1) ?? 0).toFixed(1)} fps · ${d.decodeMs.toFixed(2)} ms/frame`;
}

type ViewportHostLike = NonNullable<ReturnType<typeof useViewportHost>['host']>;

/**
 * Opens the master `pixels` stream on an engine and draws its decoded frames,
 * exactly as `usePixelPreview` does (decoded buffers go to the viewport and
 * back to the decoder's pool). Returns the cleanup.
 */
function streamFromEngine(
  source: { readonly url: string; readonly token: string },
  host: ViewportHostLike,
  sent: { current: number },
  setReport: (f: (r: PerfReport) => PerfReport) => void,
): () => void {
  const conn: EngineConnection = createEngineConnection({
    url: source.url,
    authMode: 'token',
    tokens: memoryTokenStore(source.token),
    store: createStudioStore(),
  });
  const decoder = conn.decoder;
  if (decoder === null) {
    conn.dispose();
    return () => undefined;
  }
  conn.client.connect();
  const lease = conn.client.openStream({
    kind: 'pixels',
    rate_hz: STREAM_HZ,
    params: { format: 'rgb565', decimate: 1, encoding: 'delta_lz4', tap: 'master' },
  });
  let total = 0;
  let windowFrames = 0;
  let windowDecodeMs = 0;
  let keyframes = 0;
  let errors = 0;
  const unsubDecoder = decoder.subscribe((msg) => {
    if (msg.t === 'keyframe_needed') {
      keyframes += 1;
      return;
    }
    if (msg.t === 'decode_error') {
      errors += 1;
      return;
    }
    if (msg.t !== 'pixels') return;
    if (msg.streamId !== lease.streamId() || msg.format !== PixelFormat.rgb565) {
      decoder.post({ t: 'release', streamId: msg.streamId, buffer: msg.buffer }, [msg.buffer]);
      return;
    }
    total += 1;
    windowFrames += 1;
    windowDecodeMs += msg.decodeMs;
    sent.current = total;
    window.__luxgraphFramesSent = total;
    host.send(
      {
        t: 'pixels',
        epoch: msg.epochLo,
        format: 'rgb565',
        first: msg.firstPixel,
        count: msg.count,
        decimate: msg.decimate,
        data: msg.buffer,
        stale: msg.frozen,
        decodeStartedAt: msg.decodeStartedAt,
      },
      [msg.buffer],
    );
  });
  const unsubHost = host.subscribe((msg) => {
    const id = lease.streamId();
    if (msg.t === 'pixelsDone' && id !== null)
      decoder.post({ t: 'release', streamId: id, buffer: msg.data }, [msg.data]);
  });
  let last = performance.now();
  let decodeMs = 0;
  const tick = setInterval(() => {
    const now = performance.now();
    const fps = (windowFrames * 1000) / Math.max(1, now - last);
    // A window without frames (the viewport still drawing in software) keeps the last measurement.
    if (windowFrames > 0) decodeMs = windowDecodeMs / windowFrames;
    last = now;
    windowFrames = 0;
    windowDecodeMs = 0;
    setReport((r) => ({
      ...r,
      decode: {
        fps: [...(r.decode?.fps ?? []), fps].slice(-120),
        decodeMs,
        framesDecoded: total,
        keyframeRequests: keyframes,
        decodeErrors: errors,
      },
    }));
  }, 1000);
  return () => {
    clearInterval(tick);
    unsubDecoder();
    unsubHost();
    lease.release();
    conn.dispose();
  };
}
