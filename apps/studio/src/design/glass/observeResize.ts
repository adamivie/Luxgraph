/**
 * Calls `onResize` when `el` changes size (and once at the start). Uses
 * `ResizeObserver` where it exists; elsewhere (non-layout environments such as
 * jsdom) it calls once and follows window resizes. Returns the stop function.
 */
export function observeResize(el: Element, onResize: () => void): () => void {
  if (typeof ResizeObserver === 'function') {
    const observer = new ResizeObserver(() => {
      onResize();
    });
    observer.observe(el);
    return () => {
      observer.disconnect();
    };
  }
  onResize();
  window.addEventListener('resize', onResize);
  return () => {
    window.removeEventListener('resize', onResize);
  };
}
