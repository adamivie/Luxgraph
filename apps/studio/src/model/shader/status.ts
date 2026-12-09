/**
 * The node's build state (`shader.status`, M1c-B3) as the banner shows it:
 * "last good version running" (02 §10.4 F3), black until fixed, invalid
 * stored source, GPU-suspect with "Enable" (`shader.enable`), CPU backend with
 * "Retry GPU" (`engine.gpu_retry`). No state is conveyed by colour alone: each
 * banner has a glyph and text (07 §7.9 item 6).
 */

import { type ShaderBuildState, type ShaderNodeStatus, type ShaderStatusResult } from '@/gen/proto';

import { parseShaderDiagnostics } from './reflect';

type Rec = Readonly<Record<string, unknown>>;

function rec(v: unknown): Rec | null {
  return typeof v === 'object' && v !== null && !Array.isArray(v) ? (v as Rec) : null;
}

export const SHADER_BUILD_STATES: readonly ShaderBuildState[] = [
  'ok',
  'invalid',
  'cpu_backend',
  'suspect',
  'rejected_last_good',
  'rejected_black',
];

function isState(v: unknown): v is ShaderBuildState {
  return typeof v === 'string' && (SHADER_BUILD_STATES as readonly string[]).includes(v);
}

/** Narrows one untrusted node status (unknown states are dropped: an older Studio shows nothing rather than guessing). */
export function parseNodeStatus(v: unknown): ShaderNodeStatus | null {
  const r = rec(v);
  if (r === null || typeof r['node'] !== 'string' || typeof r['ty'] !== 'string' || !isState(r['state'])) return null;
  const rawAt = r['at'];
  // The host chain of a node inside an inline subgraph (omitted at the top level); a malformed chain drops the entry.
  if (rawAt !== undefined && !(Array.isArray(rawAt) && rawAt.every((h) => typeof h === 'string'))) return null;
  const at = rawAt ?? [];
  return {
    node: r['node'],
    ...(at.length > 0 ? { at } : {}),
    ty: r['ty'],
    state: r['state'],
    diagnostics: parseShaderDiagnostics(r['diagnostics']),
  };
}

/** Narrows an untrusted `shader.status` result. */
export function parseShaderStatus(res: unknown): ShaderStatusResult | null {
  const r = rec(res);
  if (r === null || (r['backend'] !== 'cpu' && r['backend'] !== 'gpu') || !Array.isArray(r['nodes'])) return null;
  return {
    backend: r['backend'],
    nodes: (r['nodes'] as unknown[]).map(parseNodeStatus).filter((n): n is ShaderNodeStatus => n !== null),
  };
}

/** What the build banner offers. */
export type BuildBannerAction = 'enable_shader' | 'retry_gpu' | 'show_problem';

export interface BuildBanner {
  readonly state: Exclude<ShaderBuildState, 'ok'>;
  readonly tone: 'error' | 'warning' | 'info';
  /** Glyph shown with the text (never colour alone). */
  readonly glyph: string;
  readonly title: string;
  readonly detail: string;
  readonly actions: readonly BuildBannerAction[];
}

/** First error message behind a status (the driver's or reflection's words), if any. */
function firstMessage(status: ShaderNodeStatus): string | null {
  const ds = status.diagnostics ?? [];
  return (ds.find((d) => d.severity === 'Error') ?? ds[0])?.message ?? null;
}

/** The banner for a node's status, or null when it runs normally. */
export function bannerFor(status: ShaderNodeStatus): BuildBanner | null {
  const msg = firstMessage(status);
  const problem: readonly BuildBannerAction[] = msg === null ? [] : ['show_problem'];
  switch (status.state) {
    case 'ok':
      return null;
    case 'rejected_last_good':
      return {
        state: status.state,
        tone: 'warning',
        glyph: '⚠',
        title: 'Last good version running — the GPU rejected this version',
        detail: msg ?? 'The GPU driver refused to build the current source.',
        actions: problem,
      };
    case 'rejected_black':
      return {
        state: status.state,
        tone: 'error',
        glyph: '⛔',
        title: 'Renders black — the GPU rejected this version',
        detail: `No earlier version has run in this engine session, so nothing can stand in for it.${msg === null ? '' : ` ${msg}`}`,
        actions: problem,
      };
    case 'invalid':
      return {
        state: status.state,
        tone: 'error',
        glyph: '⛔',
        title: 'The stored source does not compile — the node renders black',
        detail: 'Fix the errors listed below and apply; nothing older is kept for a source loaded this way.',
        actions: problem,
      };
    case 'suspect':
      return {
        state: status.state,
        tone: 'warning',
        glyph: '⚠',
        title: 'Suspected of losing the GPU — renders black until enabled',
        detail:
          'This shader was running when the GPU was lost. Enable it to build it on the GPU again; if it was the cause, the engine recovers and marks it again.',
        actions: ['enable_shader'],
      };
    case 'cpu_backend':
      return {
        state: status.state,
        tone: 'info',
        glyph: 'ⓘ',
        title: 'The engine renders on the CPU — shader nodes are GPU-only and render black',
        detail: 'Retry the GPU once a device is available; the shader builds as soon as the engine is on a GPU.',
        actions: ['retry_gpu'],
      };
  }
}
