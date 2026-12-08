/**
 * Message protocol and state of the wire renderer, shared by the wire worker
 * (`wires.worker.ts`) and the main-thread fallback (`wireHost.ts`). The
 * canvas gets the slow-changing part of the scene (wires, blocks, the wire
 * being dragged: on edits, selection, hover, drags) separately from the
 * viewport (every pan/zoom frame, a few numbers), and draws at most once per
 * animation frame with the latest of both.
 *
 * Owner: canvas agent.
 */

import { type EntityId } from '@/model';

import { type Viewport } from '../graphEditorStore';
import { FrameCoalescer, type FrameSource } from './frameCoalescer';
import { type WireScene, type WireSurface, type WireTheme } from './WireLayer';

/** Everything of a wire scene but the viewport. */
export type WireContent = Omit<WireScene, 'viewport'>;

export type MainToWires =
  | { readonly t: 'init'; readonly canvas: WireSurface; readonly theme: WireTheme }
  | { readonly t: 'size'; readonly w: number; readonly h: number; readonly dpr: number }
  | { readonly t: 'content'; readonly content: WireContent }
  | { readonly t: 'viewport'; readonly viewport: Viewport }
  /** Activity pulse; `age` (ms) instead of a timestamp, as worker clocks have their own origin. */
  | { readonly t: 'pulse'; readonly edge: EntityId; readonly age: number }
  | { readonly t: 'dispose' };

/** The drawing side of a `WireLayer` (a fake in tests). */
export interface WireTarget {
  resize(w: number, h: number, dpr: number): void;
  /** Returns true while something animates. */
  draw(scene: WireScene, now: number): boolean;
  pulse(edge: EntityId, at: number): void;
  dispose(): void;
}

export class WireRenderer {
  readonly #target: WireTarget;
  readonly #frames: FrameCoalescer;
  readonly #now: () => number;
  #content: WireContent | null = null;
  #viewport: Viewport | null = null;
  #size: { readonly w: number; readonly h: number; readonly dpr: number } | null = null;
  #scene: WireScene | null = null;
  #disposed = false;

  constructor(target: WireTarget, frames: FrameSource, now: () => number = () => performance.now()) {
    this.#target = target;
    this.#now = now;
    this.#frames = new FrameCoalescer(frames, (at) => this.#draw(at));
  }

  handle(msg: MainToWires): void {
    if (this.#disposed) return;
    switch (msg.t) {
      case 'init':
        return;
      case 'size':
        this.#size = { w: msg.w, h: msg.h, dpr: msg.dpr };
        break;
      case 'content':
        this.#content = msg.content;
        this.#scene = null;
        break;
      case 'viewport':
        this.#viewport = msg.viewport;
        this.#scene = null;
        break;
      case 'pulse':
        this.#target.pulse(msg.edge, this.#now() - msg.age);
        break;
      case 'dispose':
        this.#disposed = true;
        this.#frames.dispose();
        this.#target.dispose();
        return;
    }
    this.#frames.schedule();
  }

  #draw(now: number): boolean {
    const content = this.#content;
    const viewport = this.#viewport;
    const size = this.#size;
    if (content === null || viewport === null || size === null) return false;
    this.#target.resize(size.w, size.h, size.dpr);
    // One scene object per change: `WireLayer.draw` skips a scene it has drawn (unless animating).
    this.#scene ??= { ...content, viewport };
    return this.#target.draw(this.#scene, now);
  }
}
