/**
 * Docking areas (07 §6.1, §6.3): left, right and bottom areas around the
 * mode's main view, each a tabbed stack of panels with a resizable split.
 * Panels move between areas from the tab's context menu; the layout is kept
 * per mode in the shell store and persisted per project by the shell.
 */

import { type ReactNode, useId } from 'react';

import { Button, Tabs } from '@/design';
import { type WorkspaceMode } from '@/state';

import { useContextMenu } from '../menus/Menu';
import { DiagnosticsPanel } from '../panels/DiagnosticsPanel';
import { BrowserPanel } from '../panels/BrowserPanel';
import { HistoryPanel } from '../panels/HistoryPanel';
import { InspectorPanel } from '../panels/InspectorPanel';
import { useServices, useShellUi } from '../services';
import * as css from './dock.css';
import { Splitter } from './Splitter';
import {
  activatePanel,
  AREA_IDS,
  AREA_LIMITS,
  type AreaId,
  type AreaState,
  movePanel,
  type PanelId,
  resizeArea,
  setAreaOpen,
} from './layoutModel';

export const PANEL_LABELS: Readonly<Record<PanelId, string>> = {
  browser: 'Browser',
  inspector: 'Inspector',
  history: 'History',
  diagnostics: 'Diagnostics',
};

const AREA_LABELS: Readonly<Record<AreaId, string>> = { left: 'Left', right: 'Right', bottom: 'Bottom' };

function PanelBody({ id }: { id: PanelId }) {
  switch (id) {
    case 'browser':
      return <BrowserPanel />;
    case 'inspector':
      return <InspectorPanel />;
    case 'history':
      return <HistoryPanel />;
    case 'diagnostics':
      return <DiagnosticsPanel />;
  }
}

function Area({ id, mode, state }: { id: AreaId; mode: WorkspaceMode; state: AreaState }) {
  const { ui } = useServices();
  const prefix = `dock-${id}${useId().replace(/:/g, '')}`;
  const active = state.active ?? state.panels[0] ?? null;
  const update = ui.getState().updateLayout;
  const menu = useContextMenu(`${AREA_LABELS[id]} area`, () => [
    ...(active === null
      ? []
      : AREA_IDS.filter((a) => a !== id).map((to) => ({
          label: `Move ${PANEL_LABELS[active]} to ${AREA_LABELS[to].toLowerCase()} area`,
          onSelect: () => {
            update((s) => movePanel(s, mode, active, to));
          },
        }))),
    {
      label: `Hide ${AREA_LABELS[id].toLowerCase()} area`,
      separatorBefore: true,
      onSelect: () => {
        update((s) => setAreaOpen(s, mode, id, false));
      },
    },
  ]);
  if (active === null) return null;
  const sizeStyle = id === 'bottom' ? { height: `${String(state.size)}px` } : { width: `${String(state.size)}px` };
  return (
    <section id={`${prefix}-area`} className={css.area} style={sizeStyle} aria-label={`${AREA_LABELS[id]} panels`}>
      <div className={css.areaHeader} {...menu}>
        <Tabs
          className={css.areaTabs}
          label={`${AREA_LABELS[id]} panels`}
          idPrefix={prefix}
          items={state.panels.map((p) => ({ id: p, label: PANEL_LABELS[p] }))}
          value={active}
          panelId={() => `${prefix}-panel`}
          onChange={(p) => {
            update((s) => activatePanel(s, mode, p));
          }}
        />
        <Button
          size="compact"
          iconOnly
          aria-label={`Hide ${AREA_LABELS[id].toLowerCase()} area`}
          onClick={() => {
            update((s) => setAreaOpen(s, mode, id, false));
          }}
        >
          ×
        </Button>
      </div>
      <div id={`${prefix}-panel`} role="tabpanel" aria-labelledby={`${prefix}-tab-${active}`} className={css.areaBody}>
        <PanelBody id={active} />
      </div>
    </section>
  );
}

function AreaSplit({ id, mode, state }: { id: AreaId; mode: WorkspaceMode; state: AreaState }) {
  const { ui } = useServices();
  const update = ui.getState().updateLayout;
  const limits = AREA_LIMITS[id];
  return (
    <Splitter
      label={`Resize ${AREA_LABELS[id].toLowerCase()} area`}
      orientation={id === 'bottom' ? 'horizontal' : 'vertical'}
      value={state.size}
      min={limits.min}
      max={limits.max}
      direction={id === 'left' ? 1 : -1}
      onResize={(size) => {
        update((s) => resizeArea(s, mode, id, size));
      }}
      onToggle={() => {
        update((s) => setAreaOpen(s, mode, id, false));
      }}
    />
  );
}

export function DockLayout({ mode, children }: { mode: WorkspaceMode; children: ReactNode }) {
  const layout = useShellUi((s) => s.layout.modes[mode]);
  const visible = (id: AreaId): boolean => layout[id].open && layout[id].panels.length > 0;
  return (
    <div className={css.dock}>
      {visible('left') && (
        <>
          <Area id="left" mode={mode} state={layout.left} />
          <AreaSplit id="left" mode={mode} state={layout.left} />
        </>
      )}
      <div className={css.center}>
        <div className={css.main}>{children}</div>
        {visible('bottom') && (
          <>
            <AreaSplit id="bottom" mode={mode} state={layout.bottom} />
            <Area id="bottom" mode={mode} state={layout.bottom} />
          </>
        )}
      </div>
      {visible('right') && (
        <>
          <AreaSplit id="right" mode={mode} state={layout.right} />
          <Area id="right" mode={mode} state={layout.right} />
        </>
      )}
    </div>
  );
}
