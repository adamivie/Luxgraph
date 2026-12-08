/**
 * The node's build state (`shader.status`, M1c-B3) as the banner shows it:
 * "last good version running" (02 §10.4 F3), black until fixed, invalid
 * stored source, GPU-suspect with "Enable" (`shader.enable`), CPU backend with
 * "Retry GPU" (`engine.gpu_retry`). No state is conveyed by colour alone: each
 * banner has a glyph and text (07 §7.9 item 6).
 *
 * Owner: editor agent.
 */

import { type ShaderBuildState, type ShaderNodeStatus, type ShaderStatusResult } from '@/gen/proto';

/** Narrows an untrusted `shader.status` result. */
export function parseShaderStatus(res: unknown): ShaderStatusResult | null {
  void res;
  throw new Error('owner: editor agent');
}

/** What the build banner offers. */
export type BuildBannerAction = 'enable_shader' | 'retry_gpu' | 'show_problem';

export interface BuildBanner {
  readonly state: Exclude<ShaderBuildState, 'ok'>;
  readonly tone: 'error' | 'warning' | 'info';
  readonly title: string;
  readonly detail: string;
  readonly actions: readonly BuildBannerAction[];
}

/** The banner for a node's status, or null when it runs normally. */
export function bannerFor(status: ShaderNodeStatus): BuildBanner | null {
  void status;
  throw new Error('owner: editor agent');
}
