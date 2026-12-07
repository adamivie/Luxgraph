import { tokens } from '../tokens';
import { gaussianBlurRGBA, saturateRGBA } from './blur';

/**
 * The pre-blurred viewport copy (07 §7.2, SC-07-5): glass panels over the 3D
 * viewport draw a ¼-resolution, Gaussian-blurred copy of it instead of using
 * `backdrop-filter` over a WebGL/WebGPU canvas. In the full app the viewport
 * worker renders the copy (§10.1); `createCanvasViewportCopy` is the
 * main-thread producer for a canvas viewport (the §10.1 main fallback, the 2D
 * preview, and the design page / VD-7).
 */

export interface ViewportCopyFrame {
  /** The blurred copy of the whole viewport, at `viewportCopyScale` of its size. */
  readonly image: CanvasImageSource & { readonly width: number; readonly height: number };
}

export interface ClientRect {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
}

export interface ViewportCopySource {
  /** The viewport's current rectangle in client (CSS px) coordinates (panels map themselves onto the copy with it). */
  readonly viewportRect: () => ClientRect;
  /** Called with each new copy (≤ `viewportCopy.maxHz`); returns the unsubscribe function. */
  readonly subscribe: (listener: (frame: ViewportCopyFrame) => void) => () => void;
  /** The latest copy, if any (panels mounting later draw it at once). */
  readonly current: () => ViewportCopyFrame | null;
}

/** σ at copy resolution that matches the panel's CSS blur radius at full resolution. */
export function copySigma(): number {
  // 07 §7.2 quotes σ = 6 px at ¼ res; matching `blur(18px)` (VD-7) needs blur.panel × scale = 4.5 px.
  return tokens.blur.panel * tokens.blur.viewportCopyScale;
}

export interface CanvasCopyOptions {
  readonly scale?: number;
  readonly maxHz?: number;
  /** Saturation applied with the blur (matches the panel's `saturate(140%)`). */
  readonly saturate?: number;
}

/**
 * Producer for a canvas viewport: `update()` takes a new copy (rate-limited to
 * `maxHz`); call it after the viewport draws. Uses an internal 2D canvas.
 */
export function createCanvasViewportCopy(
  viewport: HTMLCanvasElement,
  options: CanvasCopyOptions = {},
): ViewportCopySource & { readonly update: (nowMs?: number) => void } {
  const scale = options.scale ?? tokens.blur.viewportCopyScale;
  const maxHz = options.maxHz ?? tokens.viewportCopy.maxHz;
  const saturation = options.saturate ?? tokens.blur.saturate.panel;
  const copy = document.createElement('canvas');
  const listeners = new Set<(f: ViewportCopyFrame) => void>();
  let latest: ViewportCopyFrame | null = null;
  let lastAt = Number.NEGATIVE_INFINITY;

  return {
    viewportRect: () => viewport.getBoundingClientRect(),
    subscribe(listener) {
      listeners.add(listener);
      if (latest !== null) listener(latest);
      return () => {
        listeners.delete(listener);
      };
    },
    current: () => latest,
    update(nowMs = performance.now()) {
      if (nowMs - lastAt < 1000 / maxHz) return;
      lastAt = nowMs;
      const rect = viewport.getBoundingClientRect();
      const w = Math.max(1, Math.round(rect.width * scale));
      const h = Math.max(1, Math.round(rect.height * scale));
      if (copy.width !== w) copy.width = w;
      if (copy.height !== h) copy.height = h;
      const ctx = copy.getContext('2d', { willReadFrequently: true });
      if (ctx === null) return;
      ctx.imageSmoothingEnabled = true;
      ctx.imageSmoothingQuality = 'high';
      ctx.clearRect(0, 0, w, h);
      ctx.drawImage(viewport, 0, 0, w, h);
      const img = ctx.getImageData(0, 0, w, h);
      gaussianBlurRGBA(img.data, w, h, copySigma());
      saturateRGBA(img.data, saturation);
      ctx.putImageData(img, 0, 0);
      latest = { image: copy };
      for (const l of listeners) l(latest);
    },
  };
}
