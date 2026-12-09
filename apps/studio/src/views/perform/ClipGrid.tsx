/**
 * Clip grid (07 §12, §13.3): one column per track, one row per scene. Slot
 * contents come from the document; playing / queued / stopping state comes
 * from the session grid in `live.state` (the LiveBus). Launch (`clip.launch`)
 * and stop (`clip.stop`) need the engine's `clips.v1` feature; without it the
 * grid is read-only and says why.
 *
 * Input (07 §12.4, §22.2): a slot launches on `pointerdown`; arrow keys move a
 * roving focus over the grid and Enter / Space launch the focused slot;
 * Ctrl/Cmd+click or Ctrl+Space add a slot to the selection, Ctrl+Enter
 * launches the selection together; Escape clears the selection. Playing tiles
 * show a live thumbnail of their track, queued tiles count down to their grid
 * line in beats.
 *
 * Owner: design agent.
 */

import { type KeyboardEvent as ReactKeyboardEvent, type ReactNode, useEffect, useMemo, useRef, useState } from 'react';

import { Button, ClipSlot, type ClipSlotState } from '@/design';
import { type ClipSlotDoc, mixerColor } from '@/model';
import { type TrackSession } from '@/state';
import { EmptyState, useEngine, useSync } from '@/shell';

import * as css from './perform.css';
import { type ClipStateApi, type ClipTarget } from './useClipState';
import { type ClipThumbnails, useClipThumbnails } from './useClipThumbnails';
import { useMixer } from './useMixer';

export interface ClipGridProps {
  readonly clips: ClipStateApi;
}

/** Display state of one slot. */
export function slotState(
  slot: ClipSlotDoc | undefined,
  index: number,
  state: TrackSession | undefined,
): ClipSlotState {
  if (slot === undefined || slot.clip === null) return 'empty';
  if (state?.playing === index) {
    const leaving = state.stopping || (state.queued !== null && state.queued !== index);
    return leaving ? 'stopping' : 'playing';
  }
  if (state?.queued === index) return 'queued';
  return 'stopped';
}

/** Beats until the pending launch, one decimal ("2.3"), or undefined when unknown or due. */
export function countdownText(queuedAtBeat: number | null, beatNow: number): string | undefined {
  if (queuedAtBeat === null || !Number.isFinite(beatNow)) return undefined;
  const left = queuedAtBeat - beatNow;
  return left > 0 ? left.toFixed(1) : undefined;
}

/** Grid position after an arrow key, clamped to the grid. */
export function moveFocus(
  pos: { readonly row: number; readonly col: number },
  key: string,
  rows: number,
  cols: number,
): { row: number; col: number } | null {
  const d =
    key === 'ArrowUp'
      ? [-1, 0]
      : key === 'ArrowDown'
        ? [1, 0]
        : key === 'ArrowLeft'
          ? [0, -1]
          : key === 'ArrowRight'
            ? [0, 1]
            : key === 'Home'
              ? [0, -pos.col]
              : key === 'End'
                ? [0, cols - 1 - pos.col]
                : null;
  if (d === null) return null;
  const [dr = 0, dc = 0] = d;
  return {
    row: Math.min(rows - 1, Math.max(0, pos.row + dr)),
    col: Math.min(cols - 1, Math.max(0, pos.col + dc)),
  };
}

const slotKey = (track: string, slot: number): string => `${track}:${String(slot)}`;

/** Re-renders at ~10 Hz while some launch is pending, so queued countdowns tick. */
function useBeatTicker(active: boolean): number {
  const sync = useSync();
  const client = useEngine().connection?.client ?? null;
  const [beat, setBeat] = useState(Number.NaN);
  useEffect(() => {
    if (!active || sync === null || client === null) return;
    const read = (): void => {
      const t = sync.bus.transport;
      setBeat(t.known ? t.beatNow(client.clock) : Number.NaN);
    };
    read();
    const id = setInterval(read, 100);
    return () => {
      clearInterval(id);
    };
  }, [active, sync, client]);
  return active ? beat : Number.NaN;
}

function Poster({
  bitmap,
  width,
  height,
  testId,
}: {
  bitmap: ImageBitmap;
  width: number;
  height: number;
  testId: string;
}): ReactNode {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    ref.current?.getContext('2d')?.drawImage(bitmap, 0, 0, width, height);
  }, [bitmap, width, height]);
  return <canvas ref={ref} className={css.clipThumb} width={width} height={height} data-testid={testId} />;
}

export function thumbFor(
  thumbs: ClipThumbnails,
  track: string,
  slot: number,
  state: ClipSlotState,
): ReactNode | undefined {
  if (state === 'playing' || state === 'stopping') {
    const status = thumbs.status(track);
    if (status !== undefined) {
      // No live preview (refused or ended by the engine): say so on the tile, never retry.
      return (
        <span className={css.thumbNote} data-thumb-status={status.kind} data-testid={`clip-thumb-${track}`}>
          <span aria-hidden="true">{status.kind === 'busy' ? '◷' : '◌'}</span>
          {status.kind === 'busy' ? 'Preview busy' : 'Preview ended'}
        </span>
      );
    }
    return (
      <canvas
        ref={(el) => {
          thumbs.attach(track, el);
        }}
        className={css.clipThumb}
        width={thumbs.width}
        height={thumbs.height}
        data-testid={`clip-thumb-${track}`}
      />
    );
  }
  if (state === 'empty') return undefined;
  const poster = thumbs.poster(track, slot);
  return poster === undefined ? undefined : (
    <Poster
      bitmap={poster}
      width={thumbs.width}
      height={thumbs.height}
      testId={`clip-poster-${track}-${String(slot)}`}
    />
  );
}

/** The engine's message for a playing tile without a live preview (shown as the tile's tooltip). */
export function previewNote(thumbs: ClipThumbnails, track: string, state: ClipSlotState): string | undefined {
  if (state !== 'playing' && state !== 'stopping') return undefined;
  const status = thumbs.status(track);
  return status === undefined ? undefined : `No live preview: ${status.message}`;
}

export function ClipGrid({ clips }: ClipGridProps): ReactNode {
  const mixer = useMixer();
  const rows = mixer.rows
    .map((r) => mixer.tracks.find((t) => t.id === r.id))
    .filter((t): t is NonNullable<typeof t> => t !== undefined);
  const [focus, setFocus] = useState({ row: 0, col: 0 });
  const [selected, setSelected] = useState<ReadonlyMap<string, ClipTarget>>(() => new Map());
  const tableRef = useRef<HTMLTableElement>(null);

  const playing = useMemo(() => {
    const m = new Map<string, number>();
    for (const [id, s] of clips.tracks) if (s.playing !== null) m.set(id, s.playing);
    return m;
  }, [clips.tracks]);
  const thumbs = useClipThumbnails(playing);
  const anyQueued = [...clips.tracks.values()].some((s) => s.queuedAtBeat !== null);
  const beat = useBeatTicker(anyQueued);

  if (mixer.scenes === 0 || rows.length === 0) {
    return (
      <EmptyState title="No clips yet" next="Clips are added to track slots from the Content editors (M1c-B).">
        Each track has a column of clip slots; launch one to play it on its track.
      </EmptyState>
    );
  }

  const reason = clips.unavailableReason;
  const scenes = Array.from({ length: mixer.scenes }, (_, i) => i);
  const anyPlaying = playing.size > 0 || [...clips.tracks.values()].some((s) => s.queued !== null);
  const at = { row: Math.min(focus.row, mixer.scenes - 1), col: Math.min(focus.col, rows.length - 1) };

  const toggleSelect = (track: string, slot: number): void => {
    setSelected((prev) => {
      const next = new Map(prev);
      const k = slotKey(track, slot);
      if (next.has(k)) next.delete(k);
      else next.set(k, { track, slot });
      return next;
    });
  };
  const launchSelection = (): void => {
    if (selected.size === 0) return;
    clips.launchMany([...selected.values()]);
    setSelected(new Map());
  };
  const focusCell = (row: number, col: number): void => {
    setFocus({ row, col });
    tableRef.current?.querySelector<HTMLElement>(`[data-cell="${String(row)}:${String(col)}"] button`)?.focus();
  };
  const onKey = (e: ReactKeyboardEvent<HTMLButtonElement>, row: number, col: number, track: string): void => {
    const next = moveFocus({ row, col }, e.key, mixer.scenes, rows.length);
    if (next !== null) {
      e.preventDefault();
      focusCell(next.row, next.col);
      return;
    }
    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key === ' ') {
      e.preventDefault();
      toggleSelect(track, row);
    } else if (mod && e.key === 'Enter') {
      e.preventDefault();
      launchSelection();
    } else if (e.key === 'Escape' && selected.size > 0 && !e.shiftKey) {
      e.preventDefault();
      setSelected(new Map());
    }
  };

  return (
    <div className={css.gridWrap}>
      <table ref={tableRef} className={css.grid} aria-label="Clip grid">
        <thead>
          <tr>
            <th scope="col" className={css.sceneHead}>
              Scene
            </th>
            {rows.map((t) => (
              <th key={t.id} scope="col" className={css.gridHead}>
                {t.name}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {scenes.map((s) => (
            <tr key={s}>
              <th scope="row" className={css.sceneHead}>
                {s + 1}
              </th>
              {rows.map((t, col) => {
                const slot = t.clip_slots[s];
                const session = clips.tracks.get(t.id);
                const state = slotState(slot, s, session);
                const name = slot?.clip?.name ?? '';
                const hasStop = slot?.has_stop ?? true;
                const launchable = state !== 'empty' || hasStop;
                return (
                  <td
                    key={t.id}
                    title={reason ?? previewNote(thumbs, t.id, state)}
                    data-cell={`${String(s)}:${String(col)}`}
                  >
                    <ClipSlot
                      state={state}
                      name={name}
                      color={mixerColor(t.color)}
                      hasStop={hasStop}
                      disabled={reason !== null}
                      selected={selected.has(slotKey(t.id, s))}
                      countdown={state === 'queued' ? countdownText(session?.queuedAtBeat ?? null, beat) : undefined}
                      thumb={thumbFor(thumbs, t.id, s, state)}
                      tabIndex={launchable && at.row === s && at.col === col ? 0 : -1}
                      onKeyDown={(e) => {
                        onKey(e, s, col, t.id);
                      }}
                      onSelect={
                        state === 'empty'
                          ? undefined
                          : () => {
                              toggleSelect(t.id, s);
                            }
                      }
                      onLaunch={() => {
                        setFocus({ row: s, col });
                        // An empty slot with a stop button stops the track (07 §13.3).
                        if (state === 'empty') clips.stop(t.id);
                        else clips.launch(t.id, s);
                      }}
                    />
                  </td>
                );
              })}
            </tr>
          ))}
          <tr>
            <th scope="row" className={css.sceneHead}>
              Stop
            </th>
            {rows.map((t) => {
              const session = clips.tracks.get(t.id);
              return (
                <td key={t.id}>
                  <Button
                    size="compact"
                    aria-label={`Stop ${t.name}`}
                    disabled={
                      reason !== null || ((session?.playing ?? null) === null && (session?.queued ?? null) === null)
                    }
                    title={reason ?? `Stop ${t.name}`}
                    onClick={() => {
                      clips.stop(t.id);
                    }}
                  >
                    ■
                  </Button>
                </td>
              );
            })}
          </tr>
        </tbody>
      </table>
      <div className={css.gridFooter}>
        <span className={css.gridNote}>
          {reason ??
            (selected.size > 0
              ? `${String(selected.size)} selected · Ctrl+Enter launches them together · Esc clears`
              : 'Click a slot or press 1–8 to launch on the selected track; Ctrl+click selects several; Shift+Esc stops all.')}
        </span>
        {selected.size > 0 && (
          <Button size="compact" disabled={reason !== null} onClick={launchSelection}>
            Launch selected
          </Button>
        )}
        <Button
          size="compact"
          disabled={reason !== null || !anyPlaying}
          title={reason ?? 'Stop every track (Shift+Esc)'}
          onClick={() => {
            clips.stop();
          }}
        >
          Stop all
        </Button>
      </div>
    </div>
  );
}
