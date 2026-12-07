/**
 * The mock engine as the shell tests use it (unit and e2e): the MockEngine
 * (which follows the M1 engine's wire behaviour) on the demo project, plus the
 * accessors the tests read.
 */

import { docBindingOf, demoDocument } from '../../mock-engine/demoProject';
import { MockEngine, type MockEngineOptions } from '../../mock-engine/MockEngine';

import { type EngineStatus } from '@/net';

export { demoDocument };

/** The document path behind a live parameter of the demo project (`schema::doc_path_for_param`). */
export function docPathOfParam(param: string): string | null {
  return docBindingOf(demoDocument(), param)?.doc ?? null;
}

export interface M1aEngine {
  readonly engine: MockEngine;
  /** Engine status as published (change it with {@link M1aEngine.setStatus}). */
  status(): EngineStatus;
  setStatus(patch: Partial<EngineStatus>): void;
  /** Undo stack labels, oldest first. */
  undoLabels(): string[];
}

export type M1aOptions = MockEngineOptions;

export function createM1aEngine(opts: M1aOptions = {}): M1aEngine {
  const engine = new MockEngine(opts);
  return {
    engine,
    status: () => engine.status,
    setStatus: (patch) => {
      engine.setStatus(patch);
    },
    undoLabels: () => engine.undoLabels(),
  };
}
