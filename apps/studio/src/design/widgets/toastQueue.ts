import { tokens } from '../tokens';

/**
 * Toast queue (07 §21.1): bottom-right, at most `timing.toastMaxVisible`
 * stacked, 4 s (errors 8 s), sticky when an action is needed. Toasts with the
 * same `key` coalesce: a repeat refreshes the visible toast's timer and bumps
 * its count instead of stacking (the rate limiting policy of §21.3 belongs to
 * the shell that decides what to push). Framework-free; `useToasts` binds it.
 */

export type Severity = 'info' | 'ok' | 'warn' | 'error';

export interface ToastAction {
  readonly label: string;
  readonly run: () => void;
}

export interface ToastInput {
  readonly severity: Severity;
  readonly message: string;
  /** Coalescing key (e.g. `code:entity`). */
  readonly key?: string;
  /** Stays until dismissed (action needed). */
  readonly sticky?: boolean;
  readonly action?: ToastAction;
}

export interface Toast extends ToastInput {
  readonly id: number;
  /** How many times this toast was pushed (coalesced repeats). */
  readonly count: number;
}

export interface Timers {
  readonly set: (fn: () => void, ms: number) => unknown;
  readonly clear: (handle: unknown) => void;
}

const defaultTimers: Timers = {
  set: (fn, ms) => setTimeout(fn, ms),
  clear: (handle) => {
    clearTimeout(handle as ReturnType<typeof setTimeout>);
  },
};

export interface ToastQueue {
  readonly push: (input: ToastInput) => number;
  readonly dismiss: (id: number) => void;
  /** Pause / resume auto-dismiss (pointer over the stack, keyboard focus inside). */
  readonly setPaused: (paused: boolean) => void;
  /** Visible toasts, oldest first (a stable array between changes). */
  readonly visible: () => readonly Toast[];
  readonly subscribe: (listener: () => void) => () => void;
}

export function toastDuration(t: Pick<ToastInput, 'severity' | 'sticky'>): number | null {
  if (t.sticky === true) return null;
  return t.severity === 'error' ? tokens.timing.toastMs.error : tokens.timing.toastMs.info;
}

export function createToastQueue(
  timers: Timers = defaultTimers,
  maxVisible: number = tokens.timing.toastMaxVisible,
): ToastQueue {
  let nextId = 1;
  let shown: Toast[] = [];
  let waiting: Toast[] = [];
  let paused = false;
  const handles = new Map<number, unknown>();
  const listeners = new Set<() => void>();

  const notify = (): void => {
    for (const l of listeners) l();
  };

  const arm = (t: Toast): void => {
    const old = handles.get(t.id);
    if (old !== undefined) timers.clear(old);
    handles.delete(t.id);
    const ms = toastDuration(t);
    if (ms === null || paused) return;
    handles.set(
      t.id,
      timers.set(() => {
        dismiss(t.id);
      }, ms),
    );
  };

  const promote = (): void => {
    while (shown.length < maxVisible && waiting.length > 0) {
      const [next, ...rest] = waiting;
      if (next === undefined) break;
      waiting = rest;
      shown = [...shown, next];
      arm(next);
    }
  };

  function dismiss(id: number): void {
    const h = handles.get(id);
    if (h !== undefined) timers.clear(h);
    handles.delete(id);
    const before = shown.length + waiting.length;
    shown = shown.filter((t) => t.id !== id);
    waiting = waiting.filter((t) => t.id !== id);
    if (shown.length + waiting.length === before) return;
    promote();
    notify();
  }

  return {
    push(input) {
      if (input.key !== undefined) {
        const same = (t: Toast): boolean => t.key === input.key;
        const existing = shown.find(same) ?? waiting.find(same);
        if (existing !== undefined) {
          const updated: Toast = { ...existing, ...input, id: existing.id, count: existing.count + 1 };
          shown = shown.map((t) => (t.id === existing.id ? updated : t));
          waiting = waiting.map((t) => (t.id === existing.id ? updated : t));
          if (shown.some((t) => t.id === updated.id)) arm(updated);
          notify();
          return existing.id;
        }
      }
      const toast: Toast = { ...input, id: nextId, count: 1 };
      nextId += 1;
      waiting = [...waiting, toast];
      promote();
      notify();
      return toast.id;
    },
    dismiss,
    setPaused(next) {
      if (paused === next) return;
      paused = next;
      for (const t of shown) {
        if (paused) {
          const h = handles.get(t.id);
          if (h !== undefined) timers.clear(h);
          handles.delete(t.id);
        } else {
          arm(t);
        }
      }
    },
    visible: () => shown,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}
