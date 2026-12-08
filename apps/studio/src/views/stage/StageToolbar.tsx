/**
 * Floating stage toolbars (07 §9.2): tools, gizmo space and snapping, view
 * presets (P/F/T/S + canvas), colour mode (design / output-faithful
 * approximate / wire), overlay toggles, bookmarks menu.
 *
 * Owner: stage agent.
 */

import { type ReactNode } from 'react';

import { Tooltip } from '@/design';
import { MODEL_LABELS, PROP_MODEL_TYPES, type PropModelType } from '@/model';
import { type ColourMode, DEFAULT_CAMERA, type ViewKind } from '@/viewport';

import { BookmarksMenu } from './BookmarksMenu';
import * as css from './stage.css';
import { emitStageEvent } from './stageActions';
import { useStageDoc, useStageStoreApi, useStageUi, useViewportBus } from './stageContext';
import { autoWiring } from './stageOverlays';
import { selectedProps } from './stageStore';
import { STAGE_TOOLS } from './tools';

function ToolBtn({
  label,
  shortcut,
  pressed,
  onClick,
  children,
  disabled = false,
}: {
  readonly label: string;
  readonly shortcut?: string;
  readonly pressed?: boolean;
  readonly onClick: () => void;
  readonly children: ReactNode;
  readonly disabled?: boolean;
}) {
  return (
    <Tooltip content={label} {...(shortcut === undefined ? {} : { shortcut })}>
      <button
        type="button"
        className={css.toolButton}
        aria-label={label}
        {...(shortcut === undefined ? {} : { 'aria-keyshortcuts': shortcut })}
        {...(pressed === undefined ? {} : { 'aria-pressed': pressed })}
        disabled={disabled}
        onClick={onClick}
      >
        {children}
      </button>
    </Tooltip>
  );
}

const VIEWS: readonly { readonly kind: ViewKind; readonly label: string; readonly key: string }[] = [
  { kind: 'perspective', label: 'Perspective', key: 'P' },
  { kind: 'front', label: 'Front', key: 'F' },
  { kind: 'top', label: 'Top', key: 'T' },
  { kind: 'side', label: 'Side', key: 'S' },
];

const COLOURS: readonly { readonly mode: ColourMode; readonly label: string; readonly glyph: string }[] = [
  { mode: 'output', label: 'Output colours (approximate)', glyph: '◉' },
  { mode: 'design', label: 'Design colours', glyph: '◐' },
  { mode: 'wire', label: 'Wire order', glyph: '⇢' },
];

export interface StageToolbarProps {
  /** Model the place tool drops (07 §9.2 place browser). */
  readonly placeModel?: PropModelType;
  readonly onPlaceModel?: (m: PropModelType) => void;
}

export function StageToolbar({ placeModel = 'Line', onPlaceModel }: StageToolbarProps = {}) {
  const store = useStageStoreApi();
  const bus = useViewportBus();
  const tool = useStageUi((s) => s.tool);
  const view = useStageUi((s) => s.view);
  const colour = useStageUi((s) => s.colour);
  const snap = useStageUi((s) => s.snap);
  const space = useStageUi((s) => s.gizmoSpace);
  const wiring = useStageUi((s) => s.showWiring);
  const doc = useStageDoc();
  const auto = useStageUi((s) => !s.showWiring && autoWiring(selectedProps(s.selection), doc.props));
  const labels = useStageUi((s) => s.showLabels);
  const split = useStageUi((s) => s.split);
  const st = store.getState;
  return (
    <div className={css.header} role="toolbar" aria-label="Stage tools" aria-orientation="horizontal">
      <div className={css.toolbar} role="group" aria-label="Tools">
        {STAGE_TOOLS.map((t) => (
          <ToolBtn
            key={t.id}
            label={t.label}
            shortcut={t.key}
            pressed={tool === t.id}
            onClick={() => {
              st().setTool(t.id);
            }}
          >
            <span aria-hidden>{t.glyph}</span>
          </ToolBtn>
        ))}
      </div>
      {tool === 'place' && onPlaceModel !== undefined && (
        <select
          className={css.placeSelect}
          aria-label="Model to place"
          value={placeModel}
          onChange={(e) => {
            const m = PROP_MODEL_TYPES.find((x) => x === e.currentTarget.value);
            if (m !== undefined) onPlaceModel(m);
          }}
        >
          {PROP_MODEL_TYPES.filter((m) => m !== 'Mesh' && m !== 'PointCloud').map((m) => (
            <option key={m} value={m}>
              {MODEL_LABELS[m]}
            </option>
          ))}
        </select>
      )}
      <div className={css.toolbar} role="group" aria-label="Gizmo">
        <ToolBtn
          label={space === 'world' ? 'World space' : 'Local space'}
          shortcut="X"
          onClick={() => {
            st().setGizmoSpace(space === 'world' ? 'local' : 'world');
          }}
        >
          {space === 'world' ? 'World' : 'Local'}
        </ToolBtn>
        <ToolBtn
          label="Snap to grid"
          pressed={snap}
          onClick={() => {
            st().toggle('snap');
          }}
        >
          <span aria-hidden>⌗</span>
        </ToolBtn>
      </div>
      <span className={css.spacer} />
      <div className={css.toolbar} role="group" aria-label="View">
        {VIEWS.map((v) => (
          <ToolBtn
            key={v.kind}
            label={`${v.label} view`}
            shortcut={v.key}
            pressed={view === v.kind}
            onClick={() => {
              st().setView(v.kind);
              emitStageEvent(store, { t: 'view', kind: v.kind });
            }}
          >
            {v.key}
          </ToolBtn>
        ))}
        <ToolBtn
          label="Split view"
          pressed={split}
          onClick={() => {
            st().toggle('split');
          }}
        >
          <span aria-hidden>⊞</span>
        </ToolBtn>
        <ToolBtn
          label="Frame all"
          shortcut="Home"
          onClick={() => {
            emitStageEvent(store, { t: 'frame', what: 'all' });
          }}
        >
          <span aria-hidden>⤧</span>
        </ToolBtn>
      </div>
      <div className={css.toolbar} role="group" aria-label="Colour mode">
        {COLOURS.map((c) => (
          <ToolBtn
            key={c.mode}
            label={c.label}
            pressed={colour === c.mode}
            onClick={() => {
              st().setColour(c.mode);
            }}
          >
            <span aria-hidden>{c.glyph}</span>
          </ToolBtn>
        ))}
      </div>
      <div className={css.toolbar} role="group" aria-label="Overlays">
        <ToolBtn
          label="Show wiring"
          shortcut="Shift+W"
          pressed={wiring}
          onClick={() => {
            st().toggle('showWiring');
          }}
        >
          <span aria-hidden>⌁</span>
          {auto && (
            <span
              className={css.autoTag}
              data-testid="wiring-auto"
              title="Shown because a matrix, tree or custom grid is selected"
            >
              Auto
            </span>
          )}
        </ToolBtn>
        <ToolBtn
          label="Show labels"
          shortcut="N"
          pressed={labels}
          onClick={() => {
            st().toggle('showLabels');
          }}
        >
          <span aria-hidden>Aa</span>
        </ToolBtn>
      </div>
      <div className={css.toolbar} role="group" aria-label="Export">
        <ToolBtn
          label="Export points CSV…"
          onClick={() => {
            emitStageEvent(store, { t: 'exportPoints' });
          }}
        >
          <span aria-hidden>⇩</span>
        </ToolBtn>
      </div>
      <BookmarksMenu
        onRecall={(cam) => {
          bus.send({ t: 'camera', cam, animateMs: 200 });
        }}
        current={() => bus.get().camera ?? DEFAULT_CAMERA}
      />
    </div>
  );
}
