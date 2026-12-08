/**
 * React binding of `ReflectScheduler` (`@/model`): one scheduler per mounted
 * editor over `EngineClient.request('shader.reflect', {source})`; disposed on
 * unmount; requests stop while disconnected and resume with the current text.
 *
 * Owner: editor agent.
 */

import { type ReflectState } from '@/model';

export interface ShaderReflect {
  readonly state: ReflectState;
  readonly update: (source: string) => void;
  readonly flush: () => Promise<ReflectState>;
}

export function useShaderReflect(initialSource: string): ShaderReflect {
  void initialSource;
  throw new Error('owner: editor agent');
}
