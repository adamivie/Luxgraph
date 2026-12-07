/**
 * Minimal navigation history abstraction. The browser implementation uses the
 * History API; the memory implementation backs unit tests and any non-URL host.
 * Paths are app-relative (`/design`), independent of the deployment base.
 */
export interface RouterHistory {
  /** Current app-relative path, always starting with `/`, without query/hash. */
  readonly getPath: () => string;
  readonly push: (path: string) => void;
  readonly replace: (path: string) => void;
  /** Subscribe to path changes; returns the unsubscribe function. */
  readonly subscribe: (listener: () => void) => () => void;
}

/** Normalises a path: leading `/`, no trailing `/` (except root), no query/hash. */
export function normalizePath(path: string): string {
  const bare = path.split(/[?#]/, 1)[0] ?? '';
  const withLead = bare.startsWith('/') ? bare : `/${bare}`;
  const trimmed = withLead.length > 1 ? withLead.replace(/\/+$/, '') : withLead;
  return trimmed === '' ? '/' : trimmed;
}

/** Strips `base` (e.g. Vite's `BASE_URL`, `/studio/`) from a location pathname. */
export function stripBase(pathname: string, base: string): string {
  const b = normalizePath(base);
  if (b === '/') return normalizePath(pathname);
  if (pathname === b || pathname.startsWith(`${b}/`)) return normalizePath(pathname.slice(b.length));
  return normalizePath(pathname);
}

function joinBase(base: string, path: string): string {
  const b = normalizePath(base);
  const p = normalizePath(path);
  if (b === '/') return p;
  return p === '/' ? `${b}/` : `${b}${p}`;
}

export function createBrowserHistory(base = '/', win: Window = window): RouterHistory {
  const listeners = new Set<() => void>();
  const notify = (): void => {
    for (const l of listeners) l();
  };
  const onPop = (): void => {
    notify();
  };
  return {
    getPath: () => stripBase(win.location.pathname, base),
    push(path) {
      win.history.pushState(null, '', joinBase(base, path));
      notify();
    },
    replace(path) {
      win.history.replaceState(null, '', joinBase(base, path));
      notify();
    },
    subscribe(listener) {
      if (listeners.size === 0) win.addEventListener('popstate', onPop);
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) win.removeEventListener('popstate', onPop);
      };
    },
  };
}

export function createMemoryHistory(initialPath = '/'): RouterHistory & { readonly entries: readonly string[] } {
  const entries: string[] = [normalizePath(initialPath)];
  const listeners = new Set<() => void>();
  const notify = (): void => {
    for (const l of listeners) l();
  };
  return {
    get entries() {
      return entries;
    },
    getPath: () => entries[entries.length - 1] ?? '/',
    push(path) {
      entries.push(normalizePath(path));
      notify();
    },
    replace(path) {
      entries[entries.length - 1] = normalizePath(path);
      notify();
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}
