/**
 * Main-thread side of the wire canvas: creates the `<canvas>` inside the
 * given container and draws it from the wire worker (`wires.worker.ts`,
 * canvas transferred with `transferControlToOffscreen`) when the browser
 * supports that, else on the main thread with the same `WireRenderer`.
 * Callers send the scene content when it changes and the viewport on every
 * pan/zoom update; both sides draw at most once per animation frame.
 *
 * The canvas is created here rather than rendered by React: control of a
 * canvas can be transferred only once, and a remount (StrictMode, a new
 * graph level) needs a fresh one.
 *
 * Owner: canvas agent.
 */

import { type EntityId } from '@/model';

import { type Viewport } from '../graphEditorStore';
import { globalFrameSource } from './frameCoalescer';
import { type MainToWires, type WireContent, WireRenderer } from './wireRenderer';
import { WireLayer, type WireTheme } from './WireLayer';

export interface WireHost {
  readonly placement: 'worker' | 'main';
  setSize(w: number, h: number, dpr: number): void;
  setContent(content: WireContent): void;
  setViewport(viewport: Viewport): void;
  pulse(edge: EntityId, at: number): void;
  dispose(): void;
}

/** True when the wire canvas can be drawn from a worker (OffscreenCanvas 2D + module workers). */
export function canDrawWiresOffThread(): boolean {
  return (
    typeof Worker !== 'undefined' &&
    typeof OffscreenCanvas !== 'undefined' &&
    typeof HTMLCanvasElement !== 'undefined' &&
    'transferControlToOffscreen' in HTMLCanvasElement.prototype
  );
}

export function createWireHost(
  container: HTMLElement,
  theme: WireTheme,
  opts: { readonly className?: string; readonly placement?: 'worker' | 'main' } = {},
): WireHost {
  const canvas = document.createElement('canvas');
  canvas.setAttribute('aria-hidden', 'true');
  if (opts.className !== undefined) canvas.className = opts.className;
  container.appendChild(canvas);

  let send: (msg: MainToWires) => void;
  let placement: 'worker' | 'main' = 'main';
  if (opts.placement !== 'main' && canDrawWiresOffThread()) {
    placement = 'worker';
    const worker = new Worker(new URL('./wires.worker.ts', import.meta.url), { type: 'module', name: 'lux-wires' });
    worker.onerror = (ev) => {
      console.error('wire worker error', ev.message);
    };
    const offscreen = canvas.transferControlToOffscreen();
    worker.postMessage({ t: 'init', canvas: offscreen, theme } satisfies MainToWires, [offscreen]);
    // The worker closes itself on `dispose`.
    send = (msg) => {
      worker.postMessage(msg);
    };
  } else {
    const renderer = new WireRenderer(new WireLayer(canvas, theme), globalFrameSource());
    send = (msg) => {
      renderer.handle(msg);
    };
  }

  let disposed = false;
  let lastViewport: Viewport | null = null;
  let lastContent: WireContent | null = null;
  let lastSize = '';
  return {
    placement,
    setSize: (w, h, dpr) => {
      const key = `${String(w)}x${String(h)}@${String(dpr)}`;
      if (disposed || key === lastSize) return;
      lastSize = key;
      send({ t: 'size', w, h, dpr });
    },
    setContent: (content) => {
      if (disposed || content === lastContent) return;
      lastContent = content;
      send({ t: 'content', content });
    },
    setViewport: (viewport) => {
      if (disposed || viewport === lastViewport) return;
      lastViewport = viewport;
      send({ t: 'viewport', viewport });
    },
    pulse: (edge, at) => {
      if (!disposed) send({ t: 'pulse', edge, age: Math.max(0, performance.now() - at) });
    },
    dispose: () => {
      if (disposed) return;
      disposed = true;
      send({ t: 'dispose' });
      canvas.remove();
    },
  };
}
