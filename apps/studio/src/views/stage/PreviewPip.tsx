/**
 * Preview PiP (07 §6.1): the stage preview following the user across modes
 * (except Stage), 3D on tier ≥ 2 or the 2D raster otherwise; detachable in
 * the desktop shell later.
 *
 * Owner: stage agent.
 */

import { useRef, useState } from 'react';

import { Button, StatusChip } from '@/design';
import { useNavigate } from '@/router';

import * as css from './stage.css';
import { usePixelPreview } from './usePixelPreview';
import { useViewportHost } from './useViewportHost';

export interface PreviewPipProps {
  readonly placement: 'dock' | 'floating';
}

export function PreviewPip({ placement }: PreviewPipProps) {
  const navigate = useNavigate();
  const container = useRef<HTMLDivElement | null>(null);
  const [collapsed, setCollapsed] = useState(false);
  const { host, error } = useViewportHost(container, {
    canvasClass: css.pipCanvas,
    label: 'Preview',
    tier: 1,
    onMessage: () => undefined,
  });
  const preview = usePixelPreview(collapsed ? null : host);
  const status = error !== null ? 'unavailable' : preview.status;
  return (
    <section
      className={placement === 'floating' ? css.pip : css.canvas2d}
      aria-label="Stage preview"
      style={placement === 'dock' ? { height: '100%' } : collapsed ? { height: 'auto' } : undefined}
    >
      <div
        ref={container}
        className={css.canvas2d}
        style={{ position: 'absolute', inset: 0, display: collapsed ? 'none' : undefined }}
        role="img"
        aria-label={`Stage preview, ${preview.pixels.toLocaleString('en-US')} pixels, ${status}`}
        onDoubleClick={() => {
          navigate('/stage');
        }}
      />
      <div className={css.overlayTopLeft}>
        {status === 'live' ? (
          <StatusChip state="ok" label="Preview" lit />
        ) : (
          <StatusChip state={status === 'unavailable' ? 'warn' : 'info'} label="Preview" value={status} />
        )}
      </div>
      <div className={css.overlayTopRight}>
        <Button
          size="compact"
          aria-label={collapsed ? 'Show preview' : 'Hide preview'}
          aria-expanded={!collapsed}
          onClick={() => {
            setCollapsed((c) => !c);
          }}
        >
          {collapsed ? '▴' : '▾'}
        </Button>
        <Button
          size="compact"
          onClick={() => {
            navigate('/stage');
          }}
        >
          Open stage
        </Button>
      </div>
    </section>
  );
}
