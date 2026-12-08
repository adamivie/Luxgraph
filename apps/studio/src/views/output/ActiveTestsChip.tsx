/**
 * Active tests chip (07 §12): shows how many test patterns / identifies the
 * engine reports running (`engine.status.overlays`) and lists them with a
 * stop button each and "Stop all". Hidden when nothing runs.
 *
 * Owner: patch agent.
 */

import { type ReactNode, useRef, useState } from 'react';
import { useStore } from 'zustand';

import { Button, GlassPopover, StatusChip } from '@/design';
import { type ActiveOverlay } from '@/gen/proto';
import { useServices } from '@/shell';

import { useStageDoc } from '../stage/stageContext';
import * as css from './output.css';
import { overlayText, stopAllTests, stopOverlay } from './tests';

const NONE: readonly ActiveOverlay[] = [];

export function useActiveOverlays(): readonly ActiveOverlay[] {
  const { store } = useServices();
  return useStore(store, (s) => s.status.engine?.overlays ?? NONE);
}

export function ActiveTestsChip(): ReactNode {
  const services = useServices();
  const doc = useStageDoc();
  const overlays = useActiveOverlays();
  const anchor = useRef<HTMLSpanElement>(null);
  const [open, setOpen] = useState(false);
  if (overlays.length === 0) return null;
  const names = {
    controller: (id: string) => doc.controllers[id]?.name ?? id,
    prop: (id: string) => doc.props[id]?.name ?? id,
  };
  return (
    <>
      <span ref={anchor}>
        <StatusChip
          state="live"
          lit
          label="Tests running"
          value={String(overlays.length)}
          onClick={() => {
            setOpen((o) => !o);
          }}
        />
      </span>
      <GlassPopover
        open={open}
        onClose={() => {
          setOpen(false);
        }}
        anchorRef={anchor}
        label="Active tests"
        side="bottom"
        align="end"
      >
        <div className={css.menu}>
          <ul className={css.testsList}>
            {overlays.map((o, i) => {
              const text = overlayText(o, names);
              return (
                <li key={`${o.kind}-${String(i)}`} className={css.fixRow}>
                  <span className={css.spacer}>{text}</span>
                  <Button
                    size="compact"
                    aria-label={`Stop ${text}`}
                    onClick={() => {
                      void stopOverlay(services, o);
                    }}
                  >
                    Stop
                  </Button>
                </li>
              );
            })}
          </ul>
          <Button
            size="compact"
            onClick={() => {
              setOpen(false);
              void stopAllTests(services);
            }}
          >
            Stop all
          </Button>
        </div>
      </GlassPopover>
    </>
  );
}
