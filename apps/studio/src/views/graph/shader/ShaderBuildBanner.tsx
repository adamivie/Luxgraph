/**
 * The build banner (02 §10.4 F3, M1c-B1 §7.2): "Last good version running"
 * (the rejected build's message, "Show problem"), "Renders black until fixed",
 * "Stored source does not compile", "Suspected of losing the GPU" with
 * "Enable" (`shader.enable {ty}`, DOC_EDIT; disabled read-only with reason),
 * and "Engine is on the CPU" with "Retry GPU" (`engine.gpu_retry`). Glass
 * well with a glowing status chip per 07 §7; glyph + text, never colour
 * alone; `role="status"` (polite) except errors (`role="alert"`).
 */

import { type ReactElement, useState } from 'react';

import { Button, StatusBanner, type StatusBannerTone } from '@/design';
import { bannerFor, type BuildBanner, type ShaderNodeStatus } from '@/model';
import { reportFailure, useServices } from '@/shell';

import { OFFLINE_REASON } from '../panels/editAccess';

export interface ShaderBuildBannerProps {
  readonly status: ShaderNodeStatus;
  readonly readOnlyReason: string | null;
  readonly onShowProblem: () => void;
  /** Called after Enable / Retry GPU answered (the caller refetches the status). */
  readonly onChanged?: () => void;
  readonly id?: string;
}

const TONE: Readonly<Record<BuildBanner['tone'], StatusBannerTone>> = {
  error: 'error',
  warning: 'warn',
  info: 'info',
};

export function ShaderBuildBanner({
  status,
  readOnlyReason,
  onShowProblem,
  onChanged,
  id,
}: ShaderBuildBannerProps): ReactElement | null {
  const services = useServices();
  const [busy, setBusy] = useState(false);
  const banner = bannerFor(status);
  if (banner === null) return null;

  const call = (method: string, params: unknown, label: string): void => {
    const client = services.host.connection?.client;
    if (client === undefined) {
      services.toasts.push({ severity: 'warn', message: `${label}: ${OFFLINE_REASON}`, key: 'shader:offline' });
      return;
    }
    setBusy(true);
    client.request(method, params).then(
      () => {
        setBusy(false);
        onChanged?.();
      },
      (err: unknown) => {
        setBusy(false);
        reportFailure(services.toasts, err, label);
        onChanged?.();
      },
    );
  };

  const actions = banner.actions.map((a) => {
    switch (a) {
      case 'show_problem':
        return (
          <Button key={a} size="compact" onClick={onShowProblem}>
            Show problem
          </Button>
        );
      case 'enable_shader':
        return (
          <Button
            key={a}
            size="compact"
            disabled={readOnlyReason !== null || busy}
            title={readOnlyReason ?? 'Build this shader on the GPU again'}
            onClick={() => {
              call('shader.enable', { ty: status.ty }, 'Enable shader');
            }}
          >
            Enable
          </Button>
        );
      case 'retry_gpu':
        return (
          <Button
            key={a}
            size="compact"
            disabled={busy}
            title="Ask the engine to switch back to a GPU backend"
            onClick={() => {
              call('engine.gpu_retry', {}, 'Retry GPU');
            }}
          >
            Retry GPU
          </Button>
        );
    }
  });

  return (
    <StatusBanner
      id={id}
      tone={TONE[banner.tone]}
      glyph={banner.glyph}
      title={banner.title}
      actions={actions.length === 0 ? undefined : <>{actions}</>}
    >
      {banner.detail}
      {banner.state === 'suspect' && readOnlyReason !== null ? ` ${readOnlyReason}` : ''}
    </StatusBanner>
  );
}
