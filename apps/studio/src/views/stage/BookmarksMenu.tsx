/**
 * Bookmarks popover (07 §10.4): personal bookmarks 1…9 and shared views
 * (`Stage.views`; "Save as shared view" → `AddView`, remove →
 * `RemoveView`), the auto "Audience" view; recall eases over 200 ms.
 *
 * Owner: stage agent.
 */

import { useRef, useState } from 'react';

import { Button, GlassPopover } from '@/design';
import { type CameraSpec, namesOf, uniqueName, type View } from '@/model';
import { useServices } from '@/shell';
import { type CameraState } from '@/viewport';

import * as css from './stage.css';
import { useStageDoc, useStageStoreApi, useStageUi, useViewportBus } from './stageContext';
import { applyStage, newEntityId } from './stageEdits';

export interface BookmarksMenuProps {
  readonly onRecall: (camera: CameraState) => void;
  readonly current: () => CameraState;
}

const SLOTS = [1, 2, 3, 4, 5, 6, 7, 8, 9] as const;

export function cameraFromSpec(c: CameraSpec): CameraState {
  return {
    kind: c.fov_deg === null ? 'front' : 'perspective',
    eye: c.eye,
    target: c.target,
    up: c.up,
    fovDeg: c.fov_deg ?? 45,
    orthoHalfHeightM: c.ortho_half_height_m,
  };
}

export function specFromCamera(c: CameraState): CameraSpec {
  return {
    eye: [c.eye[0], c.eye[1], c.eye[2]],
    target: [c.target[0], c.target[1], c.target[2]],
    up: [c.up[0], c.up[1], c.up[2]],
    fov_deg: c.kind === 'perspective' ? c.fovDeg : null,
    ortho_half_height_m: c.orthoHalfHeightM,
  };
}

export function BookmarksMenu({ onRecall, current }: BookmarksMenuProps) {
  const services = useServices();
  const doc = useStageDoc();
  const store = useStageStoreApi();
  const bus = useViewportBus();
  const bookmarks = useStageUi((s) => s.bookmarks);
  const anchor = useRef<HTMLButtonElement | null>(null);
  const [open, setOpen] = useState(false);
  const views: readonly View[] = Object.values(doc.views).sort((a, b) => a.name.localeCompare(b.name));
  const recall = (c: CameraState): void => {
    onRecall(c);
    setOpen(false);
  };
  return (
    <>
      <Button
        ref={anchor}
        size="compact"
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => {
          setOpen((o) => !o);
        }}
      >
        Bookmarks
      </Button>
      <GlassPopover
        open={open}
        onClose={() => {
          setOpen(false);
        }}
        anchorRef={anchor}
        label="Camera bookmarks"
        side="bottom"
        align="end"
      >
        <div className={css.inspector} style={{ padding: 10, minWidth: 260 }}>
          <h3 className={css.sectionTitle}>Personal (1–9 recall, Ctrl+1–9 save)</h3>
          <ul className={css.list}>
            {SLOTS.map((slot) => {
              const cam = bookmarks[slot];
              return (
                <li key={slot} className={css.listItem}>
                  <span className={css.rowMeta} style={{ width: 14 }}>
                    {slot}
                  </span>
                  <span style={{ flex: '1 1 auto' }}>
                    {cam === undefined ? 'Empty' : cam.kind === 'perspective' ? 'Perspective' : cam.kind}
                  </span>
                  <Button
                    size="compact"
                    disabled={cam === undefined}
                    aria-label={`Recall bookmark ${String(slot)}`}
                    onClick={() => {
                      if (cam !== undefined) recall(cam);
                    }}
                  >
                    Go
                  </Button>
                  <Button
                    size="compact"
                    aria-label={`Save bookmark ${String(slot)}`}
                    onClick={() => {
                      store.getState().saveBookmark(slot, current());
                    }}
                  >
                    Save
                  </Button>
                </li>
              );
            })}
          </ul>
          <h3 className={css.sectionTitle}>Shared views</h3>
          <ul className={css.list}>
            <li className={css.listItem}>
              <span style={{ flex: '1 1 auto' }}>Audience</span>
              <Button
                size="compact"
                aria-label="Go to the audience view"
                onClick={() => {
                  bus.send({ t: 'view', kind: 'perspective' });
                  setOpen(false);
                }}
              >
                Go
              </Button>
            </li>
            {views.map((v) => (
              <li key={v.id} className={css.listItem}>
                <span style={{ flex: '1 1 auto' }}>{v.name}</span>
                <Button
                  size="compact"
                  aria-label={`Go to view ${v.name}`}
                  onClick={() => {
                    recall(cameraFromSpec(v.camera));
                  }}
                >
                  Go
                </Button>
                <Button
                  size="compact"
                  aria-label={`Remove view ${v.name}`}
                  onClick={() => {
                    void applyStage(services, [{ op: 'remove_view', view: v.id }], 'Remove view');
                  }}
                >
                  ×
                </Button>
              </li>
            ))}
          </ul>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(
                services,
                [
                  {
                    op: 'add_view',
                    view: {
                      id: newEntityId(),
                      name: uniqueName('View', namesOf(doc.views), true),
                      camera: specFromCamera(current()),
                    },
                  },
                ],
                'Save shared view',
              );
            }}
          >
            Save as shared view
          </Button>
        </div>
      </GlassPopover>
    </>
  );
}
