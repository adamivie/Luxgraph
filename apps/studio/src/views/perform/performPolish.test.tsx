import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { demoDocument } from '../../../tests/mock-engine/demoProject';
import { renderShell } from '../../../tests/unit/support/shellHarness';
import { previewNote, thumbFor } from './ClipGrid';
import { NO_OVERFLOW, overflowEdges, revealNext } from './overflowEdges';
import * as css from './perform.css';
import { type ClipThumbnails, type ThumbStatus } from './useClipThumbnails';

/** Ten strips 100 px wide with 10 px gaps: content 0…1090. */
const STRIPS = Array.from({ length: 10 }, (_, i) => ({ start: i * 110, end: i * 110 + 100 }));

describe('mixer overflow edges', () => {
  it('counts strips hidden past each edge', () => {
    expect(overflowEdges(0, 2000, 1090, STRIPS)).toEqual(NO_OVERFLOW);
    expect(overflowEdges(0, 500, 1090, STRIPS)).toEqual({ start: false, end: true, hiddenStart: 0, hiddenEnd: 6 });
    expect(overflowEdges(200, 500, 1090, STRIPS)).toEqual({ start: true, end: true, hiddenStart: 2, hiddenEnd: 4 });
    expect(overflowEdges(590, 500, 1090, STRIPS)).toEqual({ start: true, end: false, hiddenStart: 6, hiddenEnd: 0 });
    // Sub-pixel scroll positions are not overflow.
    expect(overflowEdges(0.6, 500, 500.8, STRIPS.slice(0, 4))).toEqual(NO_OVERFLOW);
  });

  it('reveals the next hidden strip with a gap, clamped to the content', () => {
    // The strip at 440…540 is cut at 500: scroll so it ends 12 px inside.
    expect(revealNext('end', 0, 500, 1090, STRIPS)).toBe(52);
    expect(revealNext('end', 590, 500, 1090, STRIPS)).toBeNull();
    expect(revealNext('end', 400, 500, 1090, STRIPS)).toBe(492);
    // Never past the end of the content.
    expect(revealNext('end', 400, 500, 1090, STRIPS, 200)).toBe(590);
    // Back: the strip at 110…210 is cut at 200.
    expect(revealNext('start', 200, 500, 1090, STRIPS)).toBe(98);
    expect(revealNext('start', 5, 500, 1090, STRIPS)).toBe(0);
    expect(revealNext('start', 0, 500, 1090, STRIPS)).toBeNull();
  });
});

function fakeThumbs(statuses: Readonly<Record<string, ThumbStatus>> = {}): ClipThumbnails {
  return {
    attach: () => undefined,
    poster: () => undefined,
    status: (track) => statuses[track],
    width: 96,
    height: 54,
  };
}

describe('clip tile previews', () => {
  it('a playing tile streams into a canvas until the engine refuses or ends the preview', () => {
    const live = render(<>{thumbFor(fakeThumbs(), 't1', 0, 'playing')}</>);
    expect(live.getByTestId('clip-thumb-t1').tagName).toBe('CANVAS');
    live.unmount();

    const busy = fakeThumbs({ t1: { kind: 'busy', message: 'All 16 preview slots are in use.' } });
    const view = render(<>{thumbFor(busy, 't1', 0, 'playing')}</>);
    const note = view.getByTestId('clip-thumb-t1');
    expect(note.dataset['thumbStatus']).toBe('busy');
    expect(note).toHaveTextContent('Preview busy');
    expect(previewNote(busy, 't1', 'playing')).toBe('No live preview: All 16 preview slots are in use.');
    expect(previewNote(busy, 't1', 'stopped')).toBeUndefined();
    view.unmount();

    const ended = fakeThumbs({ t2: { kind: 'ended', message: 'The track was removed.' } });
    render(<>{thumbFor(ended, 't2', 0, 'stopping')}</>);
    expect(screen.getByTestId('clip-thumb-t2')).toHaveTextContent('Preview ended');
    // Empty slots and clips without a poster draw nothing.
    expect(thumbFor(ended, 't2', 1, 'empty')).toBeUndefined();
    expect(thumbFor(ended, 't2', 1, 'stopped')).toBeUndefined();
  });
});

/** A selector for a (possibly composed) vanilla-extract class list. */
const sel = (cls: string): string => `.${cls.trim().split(/\s+/).join('.')}`;

describe('mixer strips share one grid', () => {
  it('every strip places its parts in the same named rows, so faders line up', async () => {
    const doc = demoDocument() as Record<string, unknown> & { mixer: Record<string, unknown> };
    const tracks = doc.mixer['tracks'] as Record<string, Record<string, unknown>>;
    tracks['t1'] = {
      ...tracks['t1'],
      inserts: [
        { id: 'i1', name: 'Blur', graph: 'g1', bypass: false, mix: 1 },
        { id: 'i2', name: 'Hue', graph: 'g1', bypass: true, mix: 0.5 },
        { id: 'i3', name: 'Strobe', graph: 'g1', bypass: false, mix: 1 },
      ],
    };
    const h = renderShell({ path: '/perform', engine: { doc } });
    await h.connect();
    await screen.findByTestId('perform-mode');
    const all = [...document.querySelectorAll<HTMLElement>('[data-mixer-strip]')];
    // The three track strips (the master strip sits outside the scroller).
    expect(all).toHaveLength(3);
    for (const strip of all) {
      expect(strip.matches(sel(css.strip))).toBe(true);
      // One fader row each; the fixed rows above and below it come from the shared template.
      expect(strip.querySelectorAll(`:scope > ${sel(css.faderRow)}`)).toHaveLength(1);
      expect(strip.querySelectorAll(`:scope > ${sel(css.zone.controls)}`)).toHaveLength(1);
    }
    // A strip with three inserts keeps them in its fixed-height rack (scrolling inside), with a count.
    const rack = document.querySelector<HTMLElement>(sel(css.rackZone));
    expect(rack).not.toBeNull();
    expect(rack?.querySelector(sel(css.countChip))).toHaveTextContent('3');
  });
});
