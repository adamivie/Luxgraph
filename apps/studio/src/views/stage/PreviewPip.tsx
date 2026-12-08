/**
 * Preview PiP (07 §6.1): the stage preview following the user across modes
 * (except Stage), 3D on tier ≥ 2 or the 2D raster otherwise; detachable in
 * the desktop shell later.
 *
 * Owner: stage agent.
 */

import { useEffect, useRef, useState } from 'react';

import { Button, StatusChip } from '@/design';
import { useNavigate } from '@/router';
import { parseBool, PREF_KEYS, useServices } from '@/shell';
import { type WorkspaceMode } from '@/state';

import * as css from './stage.css';
import { usePixelPreview } from './usePixelPreview';
import { useViewportHost } from './useViewportHost';

export interface PreviewPipProps {
  /**
   * `dock`: fills its container; `floating`: absolute in the main area's corner; `column`: in
   * flow at a fixed size, for a mode that reserves a column for it (Perform).
   */
  readonly placement: 'dock' | 'floating' | 'column';
  /** Controlled collapse (the floating PiP keeps it per mode in prefs). */
  readonly collapsed?: boolean;
  readonly onCollapsedChange?: (collapsed: boolean) => void;
  /** Distance from the bottom edge (floating), so the PiP never covers a safety row. */
  readonly bottom?: number;
}

export function PreviewPip({ placement, collapsed: controlled, onCollapsedChange, bottom }: PreviewPipProps) {
  const navigate = useNavigate();
  const container = useRef<HTMLDivElement | null>(null);
  const [own, setOwn] = useState(false);
  const collapsed = controlled ?? own;
  const setCollapsed = (next: boolean): void => {
    if (controlled === undefined) setOwn(next);
    onCollapsedChange?.(next);
  };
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
      className={placement === 'floating' ? css.pip : placement === 'column' ? css.pipColumn : css.canvas2d}
      aria-label="Stage preview"
      data-collapsed={collapsed || undefined}
      style={
        placement === 'dock'
          ? { height: '100%' }
          : {
              ...(collapsed ? { height: 'auto' } : {}),
              ...(bottom === undefined ? {} : { bottom: `${String(bottom)}px` }),
            }
      }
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
      <div className={css.pipBar}>
        {status === 'live' ? (
          <StatusChip state="ok" label="Preview" lit />
        ) : (
          <StatusChip state={status === 'unavailable' ? 'warn' : 'info'} label="Preview" value={status} />
        )}
        <span className={css.pipActions}>
          <Button
            size="compact"
            aria-label={collapsed ? 'Show preview' : 'Hide preview'}
            aria-expanded={!collapsed}
            aria-keyshortcuts="Alt+P"
            onClick={() => {
              setCollapsed(!collapsed);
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
        </span>
      </div>
    </section>
  );
}

/** Modes that show the floating preview (07 §6.1: every mode except Stage). */
export type PipMode = Exclude<WorkspaceMode, 'stage'>;

/**
 * The floating preview of a mode (M1c-A2 W10): bottom right, below the safety
 * layer, its collapsed state remembered per mode, `Alt+P` toggles it.
 * `docked` puts it at the bottom of a column the mode reserves beside its
 * content (07 §6.1: the PiP sits beside the dock), so it never covers it.
 */
export function FloatingPreview({
  mode,
  bottom,
  defaultCollapsed = false,
  docked = false,
}: {
  readonly mode: PipMode;
  readonly bottom?: number;
  /** Before the user chose: start collapsed (modes whose content fills the corner, e.g. Output's port table). */
  readonly defaultCollapsed?: boolean;
  /** In flow, at the bottom of its own column, instead of over the mode's content. */
  readonly docked?: boolean;
}) {
  const services = useServices();
  const key = PREF_KEYS.pipCollapsed(mode);
  const [collapsed, setCollapsed] = useState(() => services.prefs.get(key, parseBool, defaultCollapsed));
  useEffect(
    () =>
      services.registry.register({
        id: 'view.togglePreview',
        label: 'Show or hide the stage preview',
        group: 'view',
        keywords: ['preview', 'pip', 'stage', 'picture in picture'],
        defaultKeys: ['Alt+P'],
        scope: mode,
        run: () => {
          // The updater only reads the previous value; writing the pref twice (strict mode) is harmless.
          setCollapsed((c) => {
            services.prefs.set(key, !c);
            return !c;
          });
        },
      }),
    [services, mode, key],
  );
  return (
    <div className={docked ? css.pipDock : css.pipLayer}>
      <PreviewPip
        placement={docked ? 'column' : 'floating'}
        collapsed={collapsed}
        {...(bottom === undefined ? {} : { bottom })}
        onCollapsedChange={(next) => {
          setCollapsed(next);
          services.prefs.set(key, next);
        }}
      />
    </div>
  );
}
