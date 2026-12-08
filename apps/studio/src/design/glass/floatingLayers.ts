/**
 * Registry of the open floating layers (popovers, menus, sheets: 07 §7.2
 * elevation 3). Toasts read it to keep clear of an open popover (C1 polish:
 * the low-FX toast covered the engine chip popover); anything else that floats
 * can read it the same way.
 *
 * A layer registers while it is open and unregisters when it closes. Listeners
 * hear both, and also a size change of a registered layer (`notifyFloatingChanged`).
 */

type Listener = () => void;

const layers = new Set<HTMLElement>();
const listeners = new Set<Listener>();

function emit(): void {
  for (const l of [...listeners]) l();
}

/** Registers an open floating layer; the returned function unregisters it. */
export function registerFloating(el: HTMLElement): () => void {
  layers.add(el);
  emit();
  return () => {
    if (layers.delete(el)) emit();
  };
}

/** A registered layer moved or changed size. */
export function notifyFloatingChanged(): void {
  if (layers.size > 0) emit();
}

/** Listens for layers opening, closing, moving or resizing. Returns the stop function. */
export function subscribeFloating(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Rectangle in viewport pixels. */
export interface FloatingRect {
  readonly left: number;
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
}

/** The viewport rects of the open layers that are laid out (hidden or unplaced layers are left out). */
export function openFloatingRects(): FloatingRect[] {
  const out: FloatingRect[] = [];
  for (const el of layers) {
    if (!el.isConnected || el.style.visibility === 'hidden') continue;
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) continue;
    out.push({ left: r.left, top: r.top, right: r.right, bottom: r.bottom });
  }
  return out;
}
