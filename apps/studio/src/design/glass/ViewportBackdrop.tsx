import { useLayoutEffect, useRef } from 'react';

import { useFxMode } from '../fx';
import * as css from './glass.css';
import { observeResize } from './observeResize';
import { type ViewportCopyFrame, type ViewportCopySource } from './viewportCopy';

/**
 * Draws the slice of the pre-blurred viewport copy that lies behind this
 * element (07 §7.2 layer 1 over the viewport). Mounted inside a glass panel;
 * the panel's own `backdrop-filter` is off. Not rendered in low-FX.
 */
export function ViewportBackdrop({ source }: { readonly source: ViewportCopySource }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const fx = useFxMode();

  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (fx === 'low' || canvas === null) return undefined;
    const ctx = canvas.getContext('2d');
    if (ctx === null) return undefined;
    let last: ViewportCopyFrame | null = source.current();
    const draw = (frame: ViewportCopyFrame): void => {
      last = frame;
      const rect = canvas.getBoundingClientRect();
      const w = Math.max(1, Math.round(rect.width));
      const h = Math.max(1, Math.round(rect.height));
      if (canvas.width !== w) canvas.width = w;
      if (canvas.height !== h) canvas.height = h;
      const vp = source.viewportRect();
      if (vp.width <= 0 || vp.height <= 0) return;
      const sx = ((rect.left - vp.left) / vp.width) * frame.image.width;
      const sy = ((rect.top - vp.top) / vp.height) * frame.image.height;
      const sw = (rect.width / vp.width) * frame.image.width;
      const sh = (rect.height / vp.height) * frame.image.height;
      ctx.clearRect(0, 0, w, h);
      ctx.imageSmoothingEnabled = true;
      ctx.imageSmoothingQuality = 'high';
      ctx.drawImage(frame.image, sx, sy, sw, sh, 0, 0, w, h);
    };
    if (last !== null) draw(last);
    // The panel or the viewport may move without a new copy (scroll, layout): redraw the slice.
    const redraw = (): void => {
      if (last !== null) draw(last);
    };
    const stopResize = observeResize(canvas, redraw);
    window.addEventListener('scroll', redraw, true);
    window.addEventListener('resize', redraw);
    const unsubscribe = source.subscribe(draw);
    return () => {
      unsubscribe();
      stopResize();
      window.removeEventListener('scroll', redraw, true);
      window.removeEventListener('resize', redraw);
    };
  }, [source, fx]);

  return (
    <>
      <canvas ref={canvasRef} className={css.viewportCanvas} aria-hidden="true" />
      <span className={css.viewportFill} aria-hidden="true" />
    </>
  );
}
