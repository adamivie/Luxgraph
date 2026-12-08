/**
 * The build banner (02 §10.4 F3, M1c-B1 §7.2): "Last good version running"
 * (the rejected build's message, "Show problem"), "Renders black until fixed",
 * "Stored source does not compile", "Suspected of losing the GPU" with
 * "Enable" (`shader.enable {ty}`, DOC_EDIT; disabled read-only with reason),
 * and "Engine is on the CPU" with "Retry GPU" (`engine.gpu_retry`). Glass
 * well with a glowing status chip per 07 §7; glyph + text, never colour
 * alone; `role="status"` (polite) except errors (`role="alert"`).
 *
 * Owner: editor agent.
 */

import { type ReactElement } from 'react';

import { type ShaderNodeStatus } from '@/gen/proto';

export interface ShaderBuildBannerProps {
  readonly status: ShaderNodeStatus;
  readonly readOnlyReason: string | null;
  readonly onShowProblem: () => void;
}

export function ShaderBuildBanner(props: ShaderBuildBannerProps): ReactElement | null {
  void props;
  throw new Error('owner: editor agent');
}
