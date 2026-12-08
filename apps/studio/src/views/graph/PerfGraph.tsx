/**
 * `/__perf/graph` harness (docs/dev/M1c-B2-node-editor.md §6): mounts the
 * real `GraphCanvas` over a deterministic synthetic graph seeded straight
 * into a private studio store (no engine: nothing is edited, only drawn).
 * `?nodes=` sets the node count (default 500). A small HUD shows the frame
 * rate, the LOD and the mounted card count; the same numbers are published
 * on `data-*` attributes and `window.__luxgraphGraphPerf` for the Playwright
 * perf spec.
 *
 * Owner: canvas agent.
 */

import { type ReactElement, useEffect, useMemo, useState } from 'react';
import { useStore } from 'zustand';

import { builtinCatalogue, type GraphTarget, readGraphAt } from '@/model';
import { createShellServices, memoryPrefsBackend, Prefs, ShellProvider } from '@/shell';
import { createStudioStore } from '@/state';

import * as css from './canvas/canvas.css';
import { GraphCanvas } from './canvas/GraphCanvas';
import { syntheticGraph } from './canvas/syntheticGraph';
import { EMPTY_DIAGNOSTICS } from './graphApi';
import { graphStoreFor } from './graphContext';

const DEFAULT_NODES = 500;
const GRAPH_ID = 'perf';

export interface GraphPerfReport {
  readonly nodes: number;
  readonly edges: number;
  readonly mounted: number;
  readonly lod: string;
  readonly zoom: number;
  /** Frames per second over each of the last few 1 s windows. */
  readonly fps: readonly number[];
}

declare global {
  interface Window {
    __luxgraphGraphPerf?: GraphPerfReport;
  }
}

function nodeCount(): number {
  if (typeof window === 'undefined') return DEFAULT_NODES;
  const raw = Number(new URLSearchParams(window.location.search).get('nodes'));
  return Number.isFinite(raw) && raw >= 1 ? Math.floor(raw) : DEFAULT_NODES;
}

const mountedCards = (): number => document.querySelectorAll('[aria-roledescription="node"]').length;

export default function PerfGraph(): ReactElement {
  const nodes = useMemo(() => nodeCount(), []);
  const services = useMemo(() => {
    const store = createStudioStore();
    const graph = syntheticGraph(GRAPH_ID, nodes);
    store.getState().resetFromSnapshot(1, { graphs: { [GRAPH_ID]: graph } });
    return createShellServices({
      store,
      prefs: new Prefs(memoryPrefsBackend()),
      connectionFactory: () => {
        throw new Error('the graph perf harness runs without an engine');
      },
    });
  }, [nodes]);
  const target: GraphTarget = useMemo(() => ({ root: GRAPH_ID, chain: [] }), []);
  const read = useMemo(() => readGraphAt(services.store.getState().doc.view, target), [services, target]);
  const [report, setReport] = useState<GraphPerfReport | null>(null);
  // The LOD is published as it changes (goldens zoom step by step until it flips).
  const lod = useStore(graphStoreFor(services), (st) => st.lod);

  useEffect(() => {
    graphStoreFor(services).getState().open(target);
  }, [services, target]);

  useEffect(() => {
    const editor = graphStoreFor(services);
    const fps: number[] = [];
    let frames = 0;
    let windowStart = performance.now();
    let raf = 0;
    const tick = (now: number): void => {
      frames += 1;
      if (now - windowStart >= 1000) {
        fps.push(Math.round((frames * 1000) / (now - windowStart)));
        if (fps.length > 30) fps.shift();
        frames = 0;
        windowStart = now;
        const st = editor.getState();
        const next: GraphPerfReport = {
          nodes,
          edges: read?.graph.edges.size ?? 0,
          mounted: mountedCards(),
          lod: st.lod,
          zoom: st.viewport.zoom,
          fps: [...fps],
        };
        window.__luxgraphGraphPerf = next;
        setReport(next);
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(raf);
    };
  }, [services, nodes, read]);

  const last = report?.fps.at(-1);
  return (
    <ShellProvider services={services}>
      <main className={css.perfPage} aria-label="Graph perf harness">
        <output
          className={css.perfHud}
          data-testid="graph-perf"
          data-nodes={nodes}
          data-mounted={report?.mounted ?? 0}
          data-lod={lod}
          data-fps={last ?? 0}
        >
          {`${String(nodes)} nodes · ${String(read?.graph.edges.size ?? 0)} wires · ${last === undefined ? '—' : String(last)} fps · ${lod} · ${String(report?.mounted ?? 0)} cards`}
        </output>
        {read !== null && (
          <div className={css.canvasMain}>
            <GraphCanvas
              target={target}
              read={read}
              catalogue={builtinCatalogue()}
              types={null}
              diagnostics={EMPTY_DIAGNOSTICS}
              readOnlyReason={null}
            />
          </div>
        )}
      </main>
    </ShellProvider>
  );
}
