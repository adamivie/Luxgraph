/**
 * Perform mode basic (07 §13): the mixer (channel strips in track order with
 * groups, buses, master) and the clip grid, switched with a segmented
 * control. Meters appear when the engine serves them (`meters.v1`); clip
 * launching when it serves `clips.v1`. No fader caps anywhere.
 *
 * Owner: design agent.
 */

import { type ReactNode, useEffect, useRef, useState } from 'react';

import { Button, SegmentedControl, StatusChip } from '@/design';
import { EmptyState, useHasDocument, useServices } from '@/shell';

import { FloatingPreview } from '../stage/PreviewPip';
import { BusStrip } from './BusStrip';
import { ChannelStrip } from './ChannelStrip';
import { ClipGrid } from './ClipGrid';
import { MasterStrip } from './MasterStrip';
import { type OverflowEdges, useOverflowEdges } from './overflowEdges';
import * as css from './perform.css';
import { createPerformActions } from './performActions';
import { type ClipStateApi, useClipState } from './useClipState';
import { useMeters } from './useMeters';
import { useMixer } from './useMixer';

type PerformView = 'mixer' | 'clips';

const VIEW_OPTIONS = [
  { value: 'mixer', label: 'Mixer' },
  { value: 'clips', label: 'Clips' },
] as const;

const plural = (n: number): string => (n === 1 ? 'strip' : 'strips');

/** Which edges of the strip scroller fade (each edge with more strips past it). */
function fadeOf(e: OverflowEdges): 'none' | 'start' | 'end' | 'both' {
  if (e.start && e.end) return 'both';
  if (e.start) return 'start';
  return e.end ? 'end' : 'none';
}

function Mixer() {
  const mixer = useMixer();
  const { attach: attachScroller, edges, reveal } = useOverflowEdges();
  if (mixer.rows.length === 0 && mixer.buses.length === 0) {
    return (
      <EmptyState title="No tracks yet" next="Tracks are created from the Content editors (M1c-B).">
        This project has no mixer tracks. Tracks created by the engine or another client appear here immediately.
      </EmptyState>
    );
  }
  return (
    <div className={css.mixer} role="group" aria-label="Mixer" data-sends={mixer.buses.length > 0 ? 'some' : 'none'}>
      {/* Tracks and buses scroll; the master stays in view beside them. */}
      <div className={css.mixerViewport}>
        <div ref={attachScroller} className={css.mixerScroll} data-fade={fadeOf(edges)} data-testid="mixer-scroll">
          <div className={css.section} role="group" aria-label="Tracks">
            {mixer.rows.map((r) => (
              <ChannelStrip key={r.id} track={r.id} depth={r.depth} />
            ))}
          </div>
          {mixer.buses.length > 0 && (
            <div className={css.section} role="group" aria-label="Buses">
              <span className={css.sectionLabel} aria-hidden>
                Buses
              </span>
              {mixer.buses.map((b) => (
                <BusStrip key={b.id} bus={b.id} />
              ))}
            </div>
          )}
        </div>
        {edges.hiddenStart > 0 && (
          <span className={`${css.moreChip} ${css.moreChipStart}`}>
            <Button
              size="compact"
              aria-label={`Scroll to ${String(edges.hiddenStart)} more ${plural(edges.hiddenStart)} before`}
              onClick={() => {
                reveal('start');
              }}
            >
              ← {edges.hiddenStart} more
            </Button>
          </span>
        )}
        {edges.hiddenEnd > 0 && (
          <span className={`${css.moreChip} ${css.moreChipEnd}`}>
            <Button
              size="compact"
              aria-label={`Scroll to ${String(edges.hiddenEnd)} more ${plural(edges.hiddenEnd)} after`}
              onClick={() => {
                reveal('end');
              }}
            >
              {edges.hiddenEnd} more →
            </Button>
          </span>
        )}
      </div>
      <div className={css.masterDock}>
        <MasterStrip />
      </div>
    </div>
  );
}

export function PerformMode(): ReactNode {
  const services = useServices();
  const hasDoc = useHasDocument();
  const mixer = useMixer();
  const meters = useMeters();
  const clips = useClipState();
  const [view, setView] = useState<PerformView>('mixer');

  // Actions read the latest clip API through a ref (registered once per mount).
  const clipsRef = useRef<ClipStateApi>(clips);
  useEffect(() => {
    clipsRef.current = clips;
  });
  useEffect(() => {
    const offs = createPerformActions(services, () => clipsRef.current).map((a) => services.registry.register(a));
    return () => {
      for (const off of offs) off();
    };
  }, [services]);

  if (!hasDoc) {
    return (
      <EmptyState title="Perform" next="Connect to an engine to mix its tracks here.">
        The mixer shows one strip per track of the open project: meters, faders, mute, solo, blend, inserts and sends;
        the clip grid launches clips per track.
      </EmptyState>
    );
  }

  const count = mixer.rows.length;
  return (
    <div className={css.root} data-testid="perform-mode">
      <div className={css.header}>
        <h2 className={css.title}>Perform</h2>
        <SegmentedControl<PerformView> label="Perform view" options={VIEW_OPTIONS} value={view} onChange={setView} />
        <span className={css.subtitle}>
          {count === 1 ? '1 track' : `${String(count)} tracks`}
          {mixer.buses.length > 0 && ` · ${String(mixer.buses.length)} buses`}
        </span>
        <span className={css.headerEnd}>
          <StatusChip
            state={meters.available ? 'ok' : 'ghost'}
            label="Meters"
            value={meters.available ? 'live' : 'not served'}
            lit={meters.available}
          />
          <StatusChip
            state={clips.available ? 'ok' : 'ghost'}
            label="Clips"
            value={clips.available ? 'ready' : 'read-only'}
            lit={clips.available}
          />
        </span>
      </div>
      <div className={css.body}>
        {view === 'mixer' ? <Mixer /> : <ClipGrid clips={clips} />}
        {/* 07 §6.1: the preview sits beside the mixer or grid, never over the master strip. */}
        <FloatingPreview mode="perform" docked />
      </div>
    </div>
  );
}
