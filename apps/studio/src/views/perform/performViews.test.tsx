import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { demoDocument } from '../../../tests/mock-engine/demoProject';
import { renderShell } from '../../../tests/unit/support/shellHarness';
import { countdownText, moveFocus, slotState } from './ClipGrid';
import { MetersFeed, parseMetersMsg } from './useMeters';
import { thumbDecimate, trackThumbSpec } from './useClipThumbnails';

type Rec = Record<string, unknown>;

/** The demo project with a bus, sends, inserts, a group and clip slots. */
function performDoc(): Rec {
  const doc = demoDocument() as Rec & { mixer: Rec };
  const tracks = doc.mixer['tracks'] as Record<string, Rec>;
  const slot = (name: string | null) => ({
    clip: name === null ? null : { clip: `c-${name}`, graph: 'g1', name },
    has_stop: true,
  });
  tracks['t1'] = {
    ...tracks['t1'],
    inserts: [
      { id: 'i1', name: 'Blur', graph: 'g1', bypass: false, mix: 1 },
      { id: 'i2', name: 'Hue', graph: 'g2', bypass: true, mix: 0.5 },
    ],
    sends: { b1: { amount: 0.25, tap: 'Post', enabled: true } },
    clip_slots: [slot('Intro'), slot('Drop'), slot(null)],
  };
  tracks['t2'] = { ...tracks['t2'], clip_slots: [slot('Sweep')] };
  doc.mixer['buses'] = {
    b1: { id: 'b1', name: 'FX', color: [180, 120, 255], inserts: [], sends: {}, mixer: { opacity: 0.8 } },
  };
  const master = (doc.mixer['master'] ?? {}) as Rec;
  doc.mixer['master'] = { ...master, intensity: 1, bus_order: ['b1'] };
  return doc;
}

async function openPerform(features?: readonly string[]) {
  const h = renderShell({
    path: '/perform',
    engine: { doc: performDoc(), ...(features === undefined ? {} : { features }) },
  });
  await h.connect();
  await screen.findByTestId('perform-mode');
  return h;
}

describe('perform helpers', () => {
  it('parses meters defensively and keeps the latest per strip', () => {
    expect(parseMetersMsg({ strips: [] })).toBeNull();
    const msg = parseMetersMsg({
      epoch: 3,
      strips: [{ path: '/tracks/t1', levels: { mean: 2, peak: 2.5, color: [1, 0, 0] } }, { path: 4 }],
      master_pre: { mean: 0.5, peak: 0.6 },
      master_post: { mean: 0.4, peak: 0.5 },
    });
    // Values above 1 (HDR before output) are kept: no cap.
    expect(msg?.strips).toEqual([{ path: '/tracks/t1', levels: { mean: 2, peak: 2.5, color: [1, 0, 0] } }]);

    let listener: ((m: string, p: unknown) => void) | null = null;
    let subs = 0;
    const feed = new MetersFeed({
      subscribe: () => {
        subs += 1;
        return () => {
          subs -= 1;
        };
      },
      onNotification: (l) => {
        listener = l;
        return () => {
          listener = null;
        };
      },
    });
    const a = feed.retain();
    const b = feed.retain();
    expect(subs).toBe(1);
    (listener as ((m: string, p: unknown) => void) | null)?.('meters', {
      strips: [{ path: '/buses/b1', levels: { mean: 0.3, peak: 0.4 } }],
      master_pre: { mean: 0.1, peak: 0.1 },
      master_post: { mean: 0.2, peak: 0.2 },
    });
    expect(feed.level('/buses/b1')?.mean).toBe(0.3);
    expect(feed.masterLevel('post')?.mean).toBe(0.2);
    a();
    a();
    expect(subs).toBe(1);
    b();
    expect(subs).toBe(0);
    expect(feed.level('/buses/b1')).toBeNull();
  });

  it('derives clip slot states from the session grid', () => {
    const clip = { clip: { clip: 'c', graph: 'g', name: 'A' }, has_stop: true };
    const st = (playing: number | null, queued: number | null, stopping = false) => ({
      track: 't',
      playing,
      queued,
      stopping,
      queuedAtBeat: null,
    });
    expect(slotState(undefined, 0, undefined)).toBe('empty');
    expect(slotState({ clip: null, has_stop: true }, 0, undefined)).toBe('empty');
    expect(slotState(clip, 0, undefined)).toBe('stopped');
    expect(slotState(clip, 1, st(1, null))).toBe('playing');
    expect(slotState(clip, 1, st(1, 2))).toBe('stopping');
    expect(slotState(clip, 1, st(1, null, true))).toBe('stopping');
    expect(slotState(clip, 2, st(1, 2))).toBe('queued');
  });

  it('counts queued launches down in beats and moves the roving focus inside the grid', () => {
    expect(countdownText(12, 9.7)).toBe('2.3');
    expect(countdownText(12, 12)).toBeUndefined();
    expect(countdownText(null, 3)).toBeUndefined();
    expect(countdownText(4, Number.NaN)).toBeUndefined();
    expect(moveFocus({ row: 0, col: 0 }, 'ArrowUp', 4, 3)).toEqual({ row: 0, col: 0 });
    expect(moveFocus({ row: 0, col: 0 }, 'ArrowDown', 4, 3)).toEqual({ row: 1, col: 0 });
    expect(moveFocus({ row: 1, col: 2 }, 'ArrowRight', 4, 3)).toEqual({ row: 1, col: 2 });
    expect(moveFocus({ row: 1, col: 2 }, 'Home', 4, 3)).toEqual({ row: 1, col: 0 });
    expect(moveFocus({ row: 1, col: 0 }, 'End', 4, 3)).toEqual({ row: 1, col: 2 });
    expect(moveFocus({ row: 1, col: 0 }, 'a', 4, 3)).toBeNull();
  });

  it('decimates track thumbnails to about 60k pixels, 4 to 16', () => {
    expect(thumbDecimate(1000)).toBe(4);
    expect(thumbDecimate(600000)).toBe(10);
    expect(thumbDecimate(5_000_000)).toBe(16);
    expect(trackThumbSpec('t1', 4)).toEqual({
      kind: 'pixels',
      rate_hz: 15,
      params: { tap: 'track', track_id: 't1', decimate: 4, format: 'rgb565' },
    });
  });
});

describe('Perform mode', () => {
  it('renders track, bus and master strips with meters when the engine serves them', async () => {
    await openPerform();
    const mixer = screen.getByRole('group', { name: 'Mixer' });
    expect(within(mixer).getByRole('region', { name: 'Track Wash' })).toBeInTheDocument();
    expect(within(mixer).getByRole('region', { name: 'Bus FX' })).toBeInTheDocument();
    expect(within(mixer).getByRole('region', { name: 'Master' })).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'Wash level meter' })).toBeInTheDocument();
    expect(screen.getByRole('img', { name: 'Master output level meter' })).toBeInTheDocument();
    // Faders run the full 0–100% range: no cap.
    expect(screen.getByRole('slider', { name: 'Wash opacity' })).toHaveAttribute('aria-valuemax', '1');
    expect(screen.getByRole('slider', { name: 'Master intensity' })).toHaveAttribute('aria-valuemax', '1');
  });

  it('hides meters and makes clips read-only when the engine lacks the features', async () => {
    await openPerform(['patches.v1', 'binary.v1']);
    expect(screen.queryByRole('img', { name: 'Wash level meter' })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole('radio', { name: 'Clips' }));
    expect(await screen.findByText(/does not support clip launching/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Intro/ })).toHaveAttribute('aria-disabled', 'true');
  });

  it('mutes, toggles inserts and changes the blend mode as undoable document edits', async () => {
    const h = await openPerform();
    fireEvent.click(screen.getByRole('button', { name: 'Mute Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/mixer/mute')).toBe(true);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Enable Hue' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/inserts/1/bypass')).toBe(false);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Move Hue up' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/inserts/0/id')).toBe('i2');
    });
    fireEvent.click(screen.getByRole('button', { name: 'Remove Blur from Wash' }));
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/inserts')).toHaveLength(1);
    });
    expect(h.m1a.undoLabels().slice(-4)).toEqual(['Mute Wash', 'Enable Hue', 'Move Hue', 'Remove Blur']);
  });

  it('commits a bus fader and a send knob once per gesture', async () => {
    const h = await openPerform();
    const before = h.m1a.undoLabels().length;
    const fader = screen.getByRole('slider', { name: 'FX opacity' });
    fireEvent.keyDown(fader, { key: 'ArrowDown' });
    fireEvent.keyUp(fader, { key: 'ArrowDown' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/buses/b1/mixer/opacity')).toBeLessThan(0.8);
    });
    const send = screen.getByRole('slider', { name: 'Wash send to FX' });
    fireEvent.keyDown(send, { key: 'ArrowUp' });
    fireEvent.keyUp(send, { key: 'ArrowUp' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t1/sends/b1/amount')).toBeGreaterThan(0.25);
    });
    // A send to a bus the strip does not feed yet is created by the mixer command.
    const beams = screen.getByRole('slider', { name: 'Beams send to FX' });
    fireEvent.keyDown(beams, { key: 'ArrowUp' });
    fireEvent.keyUp(beams, { key: 'ArrowUp' });
    await waitFor(() => {
      expect(h.m1a.engine.getAt('/mixer/tracks/t2/sends/b1/enabled')).toBe(true);
    });
    expect(h.m1a.undoLabels().length - before).toBe(3);
  });

  it('launches and stops clips from the grid and the keyboard', async () => {
    const h = await openPerform();
    fireEvent.click(screen.getByRole('radio', { name: 'Clips' }));
    const grid = await screen.findByRole('table', { name: 'Clip grid' });
    fireEvent.keyDown(within(grid).getByRole('button', { name: /Drop/ }), { key: 'Enter' });
    await waitFor(() => {
      expect(h.m1a.engine.clipsPlaying.get('t1')).toBe(1);
    });
    await waitFor(() => {
      expect(within(grid).getByRole('button', { name: 'Stop Wash' })).not.toHaveAttribute('aria-disabled', 'true');
    });
    act(() => {
      h.services.ui.getState().select({ k: 'track', id: 't2' });
    });
    fireEvent.keyDown(window, { key: '1' });
    await waitFor(() => {
      expect(h.m1a.engine.clipsPlaying.get('t2')).toBe(0);
    });
    fireEvent.keyDown(window, { key: 'Escape', shiftKey: true });
    await waitFor(() => {
      expect(h.m1a.engine.clipsPlaying.size).toBe(0);
    });
  });

  it('floats the stage preview, collapsible with Alt+P and remembered per mode (W10)', async () => {
    const h = await openPerform();
    const pip = screen.getByRole('region', { name: 'Stage preview' });
    expect(within(pip).getByRole('button', { name: 'Hide preview' })).toHaveAttribute('aria-expanded', 'true');
    fireEvent.keyDown(window, { key: 'p', altKey: true });
    await waitFor(() => {
      expect(within(pip).getByRole('button', { name: 'Show preview' })).toHaveAttribute('aria-expanded', 'false');
    });
    expect(
      h.services.prefs.get('preview.pipCollapsed:perform', (v) => (typeof v === 'boolean' ? v : undefined), false),
    ).toBe(true);
    expect(h.services.prefs.has('preview.pipCollapsed:show')).toBe(false);
  });

  it('refuses blackout while disconnected (nothing sent)', async () => {
    const h = await openPerform();
    const blackout = screen.getByRole('button', { name: 'Blackout' });
    act(() => {
      h.m1a.engine.dropAll();
    });
    await waitFor(() => {
      expect(blackout).toHaveAttribute('aria-disabled', 'true');
    });
    const sent = h.m1a.engine.allReceived('output.blackout').length;
    fireEvent.click(blackout);
    expect(h.m1a.engine.allReceived('output.blackout')).toHaveLength(sent);
  });
});
