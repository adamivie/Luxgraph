/**
 * `/__perf/stage` harness (docs/dev/M1c-frontend.md §7): mounts a real
 * viewport, uploads a deterministic synthetic stage (1 M pixels by default,
 * `?pixels=` overrides) and feeds it a moving plasma as decoded `pixels`
 * frames at 60 Hz from a timer, as the network-driven decimated preview
 * stream delivers them (independent of the display rate). The renderer's own stats are published on `data-*` attributes and
 * `window.__luxgraphPerf` for the Playwright perf test.
 *
 * Owner: stage agent.
 */

import { useCallback, useEffect, useRef, useState } from 'react';

import {
  type CameraState,
  gradientColours,
  syntheticColours,
  syntheticStage,
  type ViewportStats,
  type ViewportToMain,
} from '@/viewport';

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

interface PerfReport {
  readonly pixels: number;
  readonly framesSent: number;
  readonly stats: ViewportStats | null;
  readonly samples: readonly number[];
  readonly backend: string | null;
}

declare global {
  interface Window {
    __luxgraphPerf?: PerfReport;
    /** Frames fed so far, updated on every send. */
    __luxgraphFramesSent?: number;
  }
}

/** `?pattern=gradient`: one static left-to-right gradient frame (the exit test 9 reference picture, used by goldens). */
function staticGradient(): boolean {
  return typeof window !== 'undefined' && new URLSearchParams(window.location.search).get('pattern') === 'gradient';
}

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
  const [report, setReport] = useState<PerfReport>({
    pixels,
    framesSent: 0,
    stats: null,
    samples: [],
    backend: null,
  });
  const sent = useRef(0);

  const onMessage = useCallback((msg: ViewportToMain) => {
    if (msg.t === 'stats') {
      const stats = msg.stats;
      setReport((r) => ({ ...r, stats, framesSent: sent.current, samples: [...r.samples, stats.fps].slice(-120) }));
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
    const stage = syntheticStage({ pixels, props: 24, seed: 7 });
    host.send({ t: 'geometry', topo: stage.topo, geom: stage.geom, lxpg: stage.lxpg.slice(0) });
    host.send({ t: 'frame', what: 'all' });
    host.send({ t: 'mode', colour: 'output', exposure: 1, showUnlit: false, bulbScale: 1, showScenery: true });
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
  }, [host, pixels, gradient]);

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
      >
        {error === null
          ? `${pixels.toLocaleString('en-US')} px · ${fps.toFixed(1)} fps · ${report.stats?.points.toLocaleString('en-US') ?? '0'} points · ${report.backend ?? 'starting'}`
          : `Viewport unavailable: ${error}`}
      </output>
    </main>
  );
}
