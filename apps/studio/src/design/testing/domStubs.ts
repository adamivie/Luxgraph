import { beforeEach, vi } from 'vitest';

/**
 * Browser APIs jsdom lacks, for design-system component tests: a no-op
 * `ResizeObserver`, `matchMedia` (never matching unless `reducedMotion`), pointer
 * capture, and a quiet `getContext` (jsdom has no canvas; it would log "not implemented").
 * Call from a test file's top level; stubs are (re)installed before each test
 * because the config restores globals after each one.
 */
export function installDomStubs({ reducedMotion = false }: { readonly reducedMotion?: boolean } = {}): void {
  beforeEach(() => {
    stub(reducedMotion);
  });
}

function stub(reducedMotion: boolean): void {
  class NoopResizeObserver {
    observe(): void {
      /* no layout in jsdom */
    }
    unobserve(): void {
      /* no layout in jsdom */
    }
    disconnect(): void {
      /* no layout in jsdom */
    }
  }
  vi.stubGlobal('ResizeObserver', NoopResizeObserver);
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: reducedMotion && query.includes('reduce'),
    media: query,
    onchange: null,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    addListener: () => undefined,
    removeListener: () => undefined,
    dispatchEvent: () => false,
  }));
  Object.defineProperty(HTMLCanvasElement.prototype, 'getContext', { configurable: true, value: () => null });
  // jsdom has no pointer capture.
  for (const name of ['setPointerCapture', 'releasePointerCapture'] as const)
    Object.defineProperty(Element.prototype, name, { configurable: true, value: () => undefined });
  Object.defineProperty(Element.prototype, 'hasPointerCapture', { configurable: true, value: () => false });
}
