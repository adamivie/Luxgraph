/**
 * Stage mode main view (07 §6.2, §9): the 3D/ortho/canvas viewport with the
 * floating tool and view toolbars, the address readout bar (09 C.4), the
 * selection builder strip, and the stage dock panels (props list, canvases,
 * groups). Owns the stage UI store and the viewport host; registers the stage
 * actions while mounted.
 *
 * Owner: stage agent.
 */

import { useEffect, useState } from 'react';

import { Button, GlassPanel } from '@/design';
import { type PropModelType, type StageCommand } from '@/model';
import { type SelRef, useServices } from '@/shell';

import { CanvasesPanel } from './CanvasInspector';
import { CanvasView } from './CanvasView';
import { exportPointsCsv } from './exportPoints';
import { ImportDialog } from './ImportDialog';
import { PropsList } from './PropsList';
import { SelectionBuilder } from './SelectionBuilder';
import * as css from './stage.css';
import { createStageActions, onStageEvent } from './stageActions';
import { useStageDoc, useStageStoreApi, useStageUi } from './stageContext';
import { applyStage, newEntityId } from './stageEdits';
import { selectedProps, type StageSelItem } from './stageStore';
import { StageToolbar } from './StageToolbar';
import { StageViewport } from './StageViewport';

const STAGE_KINDS = new Set(['prop', 'assembly', 'group', 'subprop', 'canvas', 'scenery']);

/** The shell selection for a stage item (pixels have no inspector of their own). */
export function selRefOf(item: StageSelItem | null): SelRef | null {
  if (item === null || item.k === 'pixel') return null;
  return { k: item.k, id: item.id };
}

/** Commands that delete the given stage items (props, assemblies, groups, subprops, canvases, scenery). */
export function deleteCommands(items: readonly StageSelItem[]): StageCommand[] {
  return items.flatMap((i): StageCommand[] => {
    switch (i.k) {
      case 'prop':
        return [{ op: 'remove_prop', prop: i.id }];
      case 'assembly':
        return [{ op: 'remove_assembly', assembly: i.id }];
      case 'group':
        return [{ op: 'remove_group', group: i.id }];
      case 'subprop':
        return [{ op: 'remove_sub_prop', subprop: i.id }];
      case 'canvas':
        return [{ op: 'remove_canvas', canvas: i.id }];
      case 'scenery':
        return [{ op: 'remove_scenery', scenery: i.id }];
      case 'pixel':
        return [];
    }
  });
}

export function StageMode() {
  const services = useServices();
  const store = useStageStoreApi();
  const doc = useStageDoc();
  const view = useStageUi((s) => s.view);
  const canvas = useStageUi((s) => s.canvas);
  const split = useStageUi((s) => s.split);
  const [placeModel, setPlaceModel] = useState<PropModelType>('Line');
  const [queryOpen, setQueryOpen] = useState(false);
  const [importing, setImporting] = useState<{ open: boolean; file?: File }>({ open: false });

  // Stage actions while the mode is mounted.
  useEffect(() => {
    const offs = createStageActions(store).map((a) => services.registry.register(a));
    return () => {
      for (const off of offs) off();
    };
  }, [services, store]);

  // Stage selection → shell selection (drives the inspector); shell → stage for stage kinds.
  useEffect(() => {
    const offStage = store.subscribe((next, prev) => {
      if (next.selection === prev.selection) return;
      const ref = selRefOf(next.selection.primary);
      const cur = services.ui.getState().selection;
      if (ref === null) {
        if (cur !== null && STAGE_KINDS.has(cur.k)) services.ui.getState().select(null);
      } else if (cur?.k !== ref.k || cur.id !== ref.id) services.ui.getState().select(ref);
    });
    const offShell = services.ui.subscribe((next, prev) => {
      const sel = next.selection;
      if (sel === prev.selection || sel === null || !STAGE_KINDS.has(sel.k)) return;
      const st = store.getState();
      if (st.selection.items.some((i) => i.k === sel.k && 'id' in i && i.id === sel.id)) return;
      const item = { k: sel.k, id: sel.id } as StageSelItem;
      st.select([item], item, 'replace');
    });
    return () => {
      offStage();
      offShell();
    };
  }, [services, store]);

  // Engine-backed stage events.
  useEffect(
    () =>
      onStageEvent(store, (ev) => {
        const sel = store.getState().selection;
        const props = selectedProps(sel);
        switch (ev.t) {
          case 'duplicate':
          case 'array': {
            if (props.length === 0) return;
            const copies = ev.t === 'array' ? 3 : 1;
            const commands: StageCommand[] = [];
            const created: string[] = [];
            for (let k = 1; k <= copies; k += 1) {
              const ids = props.map(() => newEntityId());
              created.push(...ids);
              commands.push({ op: 'duplicate_emitters', props, offset: [0.5 * k, 0, 0], ids });
            }
            void applyStage(services, commands, ev.t === 'array' ? 'Array props' : 'Duplicate props').then((ok) => {
              if (ok)
                store.getState().select(
                  created.map((id) => ({ k: 'prop', id })),
                  null,
                  'replace',
                );
            });
            return;
          }
          case 'delete': {
            const commands = deleteCommands(sel.items);
            if (commands.length === 0) return;
            void applyStage(
              services,
              commands,
              commands.length === 1 ? 'Delete' : `Delete ${String(commands.length)} items`,
            ).then((ok) => {
              if (ok) store.getState().clearSelection();
            });
            return;
          }
          case 'import':
            setImporting({ open: true });
            return;
          case 'exportPoints':
            void exportPointsCsv(services);
            return;
          case 'view':
          case 'frame':
            return;
        }
      }),
    [services, store],
  );

  const props = Object.keys(doc.props).length;
  const nodes = Object.values(doc.props).length;
  const showCanvas = view === 'canvas' && canvas !== null && canvas in doc.canvases;
  return (
    <div
      className={css.root}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('Files')) e.preventDefault();
      }}
      onDrop={(e) => {
        const f = e.dataTransfer.files[0];
        if (f === undefined) return;
        e.preventDefault();
        setImporting({ open: true, file: f });
      }}
    >
      <div className={css.header}>
        <h2 className={css.title}>Stage</h2>
        <span className={css.subtitle}>
          {props} {props === 1 ? 'prop' : 'props'} · {Object.keys(doc.canvases).length} canvases ·{' '}
          {Object.keys(doc.groups).length} groups
        </span>
        <span className={css.spacer} />
      </div>
      <GlassPanel className={css.listsPanel} aria-label="Stage lists" style={{ padding: 10 }}>
        <PropsList />
        <CanvasesPanel />
        <Button
          size="compact"
          aria-expanded={queryOpen}
          onClick={() => {
            setQueryOpen((o) => !o);
          }}
        >
          {queryOpen ? 'Hide selection query' : 'Select by query…'}
        </Button>
        {queryOpen && <SelectionBuilder />}
      </GlassPanel>
      <div style={{ display: 'flex', flexDirection: 'column', gap: 8, minHeight: 0, minWidth: 0 }}>
        <StageToolbar placeModel={placeModel} onPlaceModel={setPlaceModel} />
        <div className={css.stageArea} data-split={!showCanvas && split} style={{ flex: '1 1 auto' }}>
          {showCanvas ? (
            <CanvasView canvas={canvas} />
          ) : split ? (
            ([0, 1, 2, 3] as const).map((p) => (
              <StageViewport key={p} pane={p} label={`Stage viewport ${String(p + 1)}`} placeModel={placeModel} />
            ))
          ) : (
            <StageViewport label="Stage viewport" placeModel={placeModel} />
          )}
        </div>
      </div>
      <ImportDialog
        open={importing.open}
        {...(importing.file === undefined ? {} : { file: importing.file })}
        onClose={() => {
          setImporting({ open: false });
        }}
      />
      <span className={css.srOnly} aria-live="polite">
        {nodes === 0 ? '' : `${String(nodes)} props loaded`}
      </span>
    </div>
  );
}
