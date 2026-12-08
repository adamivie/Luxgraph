/**
 * Reflect-as-you-type (07 §8.11): `shader.reflect {source}` debounced after
 * typing pauses, at most one request in flight, stale answers dropped (a
 * response is applied only if its source is still the editor's text), and
 * results memoized by source so undo/redo in the editor answers at once.
 * Timers and the RPC are injected, so the scheduler is unit-tested with fake
 * time.
 *
 * Owner: editor agent.
 */

import { type Diagnostic, type ShaderReflectResult } from '@/gen/proto';

/** Debounce before reflecting the current text. */
export const REFLECT_DEBOUNCE_MS = 150;

/** What the editor shows for one source. */
export type ReflectState =
  | { readonly kind: 'idle' }
  | { readonly kind: 'pending'; readonly source: string }
  | {
      readonly kind: 'done';
      readonly source: string;
      readonly result: ShaderReflectResult;
      /** Error-severity diagnostics present (Apply is disabled). */
      readonly hasErrors: boolean;
    }
  | { readonly kind: 'failed'; readonly source: string; readonly message: string };

export interface ReflectSchedulerOptions {
  readonly reflect: (source: string) => Promise<unknown>;
  readonly onState: (state: ReflectState) => void;
  readonly debounceMs?: number;
  readonly setTimer?: (cb: () => void, ms: number) => unknown;
  readonly clearTimer?: (handle: unknown) => void;
  /** Memoized results kept (LRU). */
  readonly memo?: number;
}

/** Narrows an untrusted `shader.reflect` result. */
export function parseReflectResult(res: unknown): ShaderReflectResult | null {
  void res;
  throw new Error('owner: editor agent');
}

/** `true` if any diagnostic is an error. */
export function hasErrorDiagnostics(diagnostics: readonly Diagnostic[]): boolean {
  void diagnostics;
  throw new Error('owner: editor agent');
}

export class ReflectScheduler {
  constructor(opts: ReflectSchedulerOptions) {
    void opts;
    throw new Error('owner: editor agent');
  }

  /** The editor text changed. */
  update(source: string): void {
    void source;
    throw new Error('owner: editor agent');
  }

  /** Reflect now (Apply, Ctrl+Enter), bypassing the debounce. */
  flush(): Promise<ReflectState> {
    throw new Error('owner: editor agent');
  }

  dispose(): void {
    throw new Error('owner: editor agent');
  }
}
