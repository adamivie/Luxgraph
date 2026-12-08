/**
 * Mounts a viewport (07 §10) into a container element: creates its own
 * `<canvas>` (an OffscreenCanvas transfer is one-shot, so each mount gets a
 * fresh element), starts the host (worker or main thread), keeps it sized
 * to the container and tears it down on unmount.
 *
 * Owner: stage agent.
 */

import { type RefObject, useEffect, useRef, useState, useSyncExternalStore } from 'react';

import {
  type CameraState,
  createViewportHost,
  DEFAULT_CAMERA,
  qualityFor,
  type ViewportHost,
  type ViewportToMain,
} from '@/viewport';

import { viewportTheme } from './stageContext';

class Holder {
  private host: ViewportHost | null = null;
  private failed: string | null = null;
  private readonly listeners = new Set<() => void>();
  readonly get = (): ViewportHost | null => this.host;
  readonly error = (): string | null => this.failed;
  readonly subscribe = (l: () => void): (() => void) => {
    this.listeners.add(l);
    return () => this.listeners.delete(l);
  };
  set(host: ViewportHost | null, failed: string | null = null): void {
    this.host = host;
    this.failed = failed;
    for (const l of this.listeners) l();
  }
}

export interface ViewportHostState {
  readonly host: ViewportHost | null;
  /** Why the viewport could not start (no WebGL2, worker failure). */
  readonly error: string | null;
}

export function useViewportHost(
  container: RefObject<HTMLElement | null>,
  opts: {
    readonly camera?: CameraState;
    readonly canvasClass: string;
    readonly label: string;
    readonly onMessage: (msg: ViewportToMain) => void;
    /** Points budget tier (2 = desktop). */
    readonly tier?: 0 | 1 | 2 | 3;
  },
): ViewportHostState {
  const [holder] = useState(() => new Holder());
  const onMessage = useRef(opts.onMessage);
  useEffect(() => {
    onMessage.current = opts.onMessage;
  });
  const { canvasClass, label, tier = 2 } = opts;
  const initialCamera = useRef(opts.camera ?? DEFAULT_CAMERA);

  useEffect(() => {
    const el = container.current;
    if (el === null) return;
    const canvas = document.createElement('canvas');
    canvas.className = canvasClass;
    canvas.setAttribute('aria-hidden', 'true');
    canvas.dataset['viewport'] = label;
    el.prepend(canvas);
    const rect = el.getBoundingClientRect();
    const dpr = typeof window === 'undefined' ? 1 : Math.min(2, window.devicePixelRatio || 1);
    let disposed = false;
    let host: ViewportHost | null = null;
    let observer: ResizeObserver | null = null;
    createViewportHost({
      canvas,
      init: {
        dpr,
        width: Math.max(1, rect.width),
        height: Math.max(1, rect.height),
        quality: qualityFor(tier),
        theme: viewportTheme(),
        camera: initialCamera.current,
        glassCopy: false,
      },
      onMessage: (msg) => {
        onMessage.current(msg);
      },
    }).then(
      (h) => {
        if (disposed) {
          h.dispose();
          return;
        }
        host = h;
        holder.set(h);
        if (typeof ResizeObserver !== 'undefined') {
          observer = new ResizeObserver((entries) => {
            const r = entries[0]?.contentRect;
            if (r === undefined || r.width === 0 || r.height === 0) return;
            h.send({ t: 'resize', width: r.width, height: r.height, dpr: Math.min(2, window.devicePixelRatio || 1) });
          });
          observer.observe(el);
        }
      },
      (err: unknown) => {
        if (!disposed) holder.set(null, err instanceof Error ? err.message : String(err));
      },
    );
    return () => {
      disposed = true;
      observer?.disconnect();
      host?.dispose();
      holder.set(null);
      canvas.remove();
    };
  }, [container, holder, canvasClass, label, tier]);

  const host = useSyncExternalStore(holder.subscribe, holder.get, holder.get);
  const error = useSyncExternalStore(holder.subscribe, holder.error, holder.error);
  return { host, error };
}
