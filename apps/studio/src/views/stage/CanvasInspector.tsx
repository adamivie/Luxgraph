/**
 * Canvas inspector + canvases dock panel (07 §9.7, 03 §10): list with slot
 * order (drag → `canvas_order`), add/remove, members (selection builder),
 * projection, bounds, resolution, aspect, filter, footprint, edge; compiled
 * info from `stage.canvases` (resolution, members, invalid projections).
 *
 * Owner: stage agent.
 */

import { useEffect, useState } from 'react';

import { Button } from '@/design';
import {
  type AspectPolicy,
  type Canvas,
  type CanvasInfo,
  type CanvasProjection,
  type EdgeMode,
  type Json,
  orderedCanvases,
  parseSelectionExpr,
  renderSelection,
  type StageCanvasesResult,
  namesOf,
  uniqueName,
} from '@/model';
import { type SelRef, useServices } from '@/shell';

import { CheckRow, NumberRow, Row, Section, SelectRow } from './controls';
import { SelectionBuilder } from './SelectionBuilder';
import * as css from './stage.css';
import { useStageDoc, useStageStoreApi } from './stageContext';
import { applyStage, esc, newEntityId, setStage } from './stageEdits';

export interface CanvasInspectorProps {
  readonly selection: SelRef;
}

/** Compiled canvas info from `stage.canvases` (B4), refreshed when the stage changes; empty when unavailable. */
export function useCanvasInfo(): ReadonlyMap<string, CanvasInfo> {
  const services = useServices();
  const doc = useStageDoc();
  const [info, setInfo] = useState<ReadonlyMap<string, CanvasInfo>>(new Map());
  useEffect(() => {
    const client = services.host.connection?.client;
    if (client === undefined) return;
    let live = true;
    client.request('stage.canvases', {}).then(
      (res) => {
        const list = (res as Partial<StageCanvasesResult> | null)?.canvases ?? [];
        if (live) setInfo(new Map(list.map((c) => [c.id, c])));
      },
      () => {
        // B4 not available: the inspector shows the document values only.
      },
    );
    return () => {
      live = false;
    };
  }, [services, doc.canvases, doc.props]);
  return info;
}

const PROJECTIONS = ['planar', 'cylindrical', 'spherical', 'polar', 'perspective'] as const;
type ProjKind = (typeof PROJECTIONS)[number];

function defaultProjection(kind: ProjKind): CanvasProjection {
  const basis = { origin: [0, 0, 0] as const, u: [1, 0, 0] as const, v: [0, 1, 0] as const };
  switch (kind) {
    case 'planar':
      return { kind, basis };
    case 'polar':
      return { kind, basis };
    case 'cylindrical':
      return { kind, origin: [0, 0, 0], axis: [0, 1, 0], zero: [0, 0, 1] };
    case 'spherical':
      return { kind, center: [0, 0, 0], mapping: 'equirect' };
    case 'perspective':
      return { kind, eye: [0, 1.6, 6], target: [0, 1, 0], up: [0, 1, 0], fov_deg: 50 };
  }
}

export function CanvasInspector({ selection }: CanvasInspectorProps) {
  const doc = useStageDoc();
  const c = doc.canvases[selection.id];
  const info = useCanvasInfo().get(selection.id);
  if (c === undefined)
    return (
      <div className={css.inspector}>
        <p className={css.muted}>This canvas no longer exists.</p>
      </div>
    );
  return <CanvasForm c={c} info={info} />;
}

function CanvasForm({ c, info }: { readonly c: Canvas; readonly info: CanvasInfo | undefined }) {
  const services = useServices();
  const doc = useStageDoc();
  const store = useStageStoreApi();
  const path = `/stage/canvases/${esc(c.id)}`;
  const parsed = parseSelectionExpr(c.members);
  const membersText = parsed === null ? '' : renderSelection(parsed, doc);
  const set = (key: string, value: Json, label: string): void => {
    void setStage(services, `${path}/${key}`, value, label);
  };
  const projKind: ProjKind = c.projection.kind === 'custom' ? 'planar' : c.projection.kind;
  return (
    <div className={css.inspector} aria-label={`Canvas ${c.name}`}>
      <div className={css.inspectorHead}>
        <span className={css.inspectorGlyph} aria-hidden>
          ▭
        </span>
        <div style={{ flex: '1 1 auto', minWidth: 0 }}>
          <strong>{c.name}</strong>
          <div className={css.muted}>
            Canvas
            {info === undefined
              ? ''
              : ` · ${String(info.resolution[0])}×${String(info.resolution[1])} · ${String(info.members)} px${info.invalid > 0 ? ` · ${String(info.invalid)} invalid` : ''}`}
          </div>
        </div>
        <Button
          size="compact"
          onClick={() => {
            store.getState().setView('canvas', c.id);
          }}
        >
          Open
        </Button>
      </div>
      <Section title="Members">
        <SelectionBuilder
          key={membersText}
          initial={membersText}
          label="Query"
          labelStyle="field"
          onApply={(expr) => {
            set('members', expr, 'Canvas members');
          }}
        />
      </Section>
      <Section title="Projection">
        <SelectRow<ProjKind>
          label="Projection"
          value={projKind}
          options={PROJECTIONS}
          onChange={(k) => {
            set('projection', defaultProjection(k) as unknown as Json, 'Canvas projection');
          }}
        />
        {c.projection.kind === 'spherical' && (
          <SelectRow
            label="Mapping"
            value={c.projection.mapping}
            options={['equirect', 'octahedral'] as const}
            onChange={(m) => {
              set('projection/mapping', m, 'Canvas mapping');
            }}
          />
        )}
        {c.projection.kind === 'perspective' && (
          <NumberRow
            label="Field of view"
            value={c.projection.fov_deg}
            min={1}
            max={170}
            unit="°"
            decimals={0}
            send={(v, g) => {
              void setStage(services, `${path}/projection/fov_deg`, v, 'Canvas field of view', g?.group);
            }}
          />
        )}
      </Section>
      <Section title="Bounds and resolution">
        <CheckRow
          label="Fit to members"
          checked={c.bounds.kind === 'fit'}
          onChange={(fit) => {
            if (fit) set('bounds', { kind: 'fit', margin: 0 }, 'Canvas bounds');
            else void applyStage(services, [{ op: 'fit_canvas_to_members', canvas: c.id }], 'Freeze canvas bounds');
          }}
        />
        {c.bounds.kind === 'fit' ? (
          <NumberRow
            label="Margin"
            value={c.bounds.margin}
            min={0}
            max={1}
            step={0.01}
            decimals={2}
            send={(v, g) => {
              void setStage(services, `${path}/bounds/margin`, v, 'Canvas margin', g?.group);
            }}
          />
        ) : (
          <Row label="Fixed bounds">
            <span className={css.mono}>
              {c.bounds.min.map((n) => n.toFixed(2)).join(', ')} → {c.bounds.max.map((n) => n.toFixed(2)).join(', ')}
            </span>
          </Row>
        )}
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'fit_canvas_to_members', canvas: c.id }], 'Fit canvas to members');
            }}
          >
            Fit to members
          </Button>
        </div>
        <SelectRow
          label="Resolution"
          value={c.resolution.kind}
          options={[
            { value: 'auto', label: 'Automatic' },
            { value: 'fixed', label: 'Fixed' },
          ]}
          onChange={(k) => {
            set(
              'resolution',
              k === 'auto' ? { kind: 'auto', max: 512 } : { kind: 'fixed', w: 128, h: 64 },
              'Canvas resolution',
            );
          }}
        />
        {c.resolution.kind === 'auto' ? (
          <NumberRow
            label="Max size"
            value={c.resolution.max}
            min={8}
            max={4096}
            decimals={0}
            send={(v, g) => {
              void setStage(services, `${path}/resolution/max`, Math.round(v), 'Canvas resolution', g?.group);
            }}
          />
        ) : (
          <>
            <NumberRow
              label="Width"
              value={c.resolution.w}
              min={1}
              max={8192}
              decimals={0}
              send={(v, g) => {
                void setStage(services, `${path}/resolution/w`, Math.round(v), 'Canvas width', g?.group);
              }}
            />
            <NumberRow
              label="Height"
              value={c.resolution.h}
              min={1}
              max={8192}
              decimals={0}
              send={(v, g) => {
                void setStage(services, `${path}/resolution/h`, Math.round(v), 'Canvas height', g?.group);
              }}
            />
          </>
        )}
        <SelectRow<AspectPolicy>
          label="Aspect"
          value={c.aspect}
          options={['fit', 'stretch', 'fill']}
          onChange={(v) => {
            set('aspect', v, 'Canvas aspect');
          }}
        />
        <SelectRow<EdgeMode>
          label="Edge"
          value={c.edge}
          options={['clamp', 'repeat', 'transparent']}
          onChange={(v) => {
            set('edge', v, 'Canvas edge');
          }}
        />
        <SelectRow
          label="Filter"
          value={c.filter?.kind ?? 'auto'}
          options={[
            { value: 'auto', label: 'Automatic' },
            { value: 'nearest', label: 'Nearest' },
            { value: 'bilinear', label: 'Bilinear' },
            { value: 'area', label: 'Area' },
          ]}
          onChange={(k) => {
            set(
              'filter',
              k === 'auto' ? null : k === 'area' ? { kind: 'area', taps: 4 } : { kind: k },
              'Canvas filter',
            );
          }}
        />
        <SelectRow
          label="Footprint"
          value={c.footprint.kind}
          options={[
            { value: 'knn', label: 'Nearest neighbours' },
            { value: 'fixed', label: 'Fixed radius' },
          ]}
          onChange={(k) => {
            set('footprint', k === 'knn' ? { kind: 'knn' } : { kind: 'fixed', r: 0.02 }, 'Canvas footprint');
          }}
        />
      </Section>
      <div className={css.actions}>
        <Button
          size="compact"
          onClick={() => {
            void applyStage(services, [{ op: 'remove_canvas', canvas: c.id }], 'Remove canvas');
          }}
        >
          Remove canvas
        </Button>
      </div>
    </div>
  );
}

/** The canvases dock list: slot order, add, reorder (Alt+↑/↓), open. */
export function CanvasesPanel() {
  const services = useServices();
  const doc = useStageDoc();
  const store = useStageStoreApi();
  const canvases = orderedCanvases(doc);
  const move = (index: number, delta: number): void => {
    const order = canvases.map((c) => c.id);
    const j = index + delta;
    if (j < 0 || j >= order.length) return;
    const [x] = order.splice(index, 1);
    if (x !== undefined) order.splice(j, 0, x);
    void setStage(services, '/stage/canvas_order', order, 'Reorder canvases');
  };
  return (
    <div>
      <div className={css.sectionHead}>
        <span style={{ flex: '1 1 auto' }}>Canvases</span>
        <Button
          size="compact"
          onClick={() => {
            const id = newEntityId();
            void applyStage(
              services,
              [
                {
                  op: 'add_canvas',
                  canvas: { id, name: uniqueName('Canvas', namesOf(doc.canvases), true), members: 'All' },
                },
              ],
              'Add canvas',
            ).then((ok) => {
              if (ok) services.ui.getState().select({ k: 'canvas', id });
            });
          }}
        >
          Add
        </Button>
      </div>
      {canvases.length === 0 ? (
        <p className={css.muted}>No canvases. A canvas maps props into a 2D image for effects.</p>
      ) : (
        <ul className={css.tree} aria-label="Canvases">
          {canvases.map((c, i) => (
            <li key={c.id}>
              <button
                type="button"
                className={css.row}
                aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
                onClick={() => {
                  services.ui.getState().select({ k: 'canvas', id: c.id });
                }}
                onDoubleClick={() => {
                  store.getState().setView('canvas', c.id);
                }}
                onKeyDown={(e) => {
                  if (e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
                    e.preventDefault();
                    move(i, e.key === 'ArrowUp' ? -1 : 1);
                  }
                }}
              >
                <span className={css.rowGlyph} aria-hidden>
                  ▭
                </span>
                <span className={css.rowName}>{c.name}</span>
                <span className={css.rowMeta}>slot {i + 1}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
