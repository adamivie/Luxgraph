import { act, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';

import { type FloatingRect, openFloatingRects, registerFloating } from '../glass/floatingLayers';
import { installDomStubs } from '../testing/domStubs';
import { ToastRegion } from './Toast';
import { insetsAbove, placeToasts, TOAST_GAP } from './toastPlacement';
import { createToastQueue } from './toastQueue';

installDomStubs();

const VIEW = { width: 1440, height: 900 };
const STACK = { width: 360, height: 60 };
const HOME = { right: 16, bottom: 40 };

function stackRect(right: number, bottom: number): FloatingRect {
  return {
    left: VIEW.width - right - STACK.width,
    top: VIEW.height - bottom - STACK.height,
    right: VIEW.width - right,
    bottom: VIEW.height - bottom,
  };
}

function overlaps(a: FloatingRect, b: FloatingRect): boolean {
  return a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
}

/** The engine chip popover: bottom-right, opened upwards from the status bar. */
const ENGINE_POPOVER: FloatingRect = { left: 1100, top: 560, right: 1430, bottom: 870 };

describe('placeToasts', () => {
  it('stays home when nothing is open', () => {
    expect(placeToasts(VIEW, STACK, HOME, [])).toEqual({ kind: 'placed', ...HOME, moved: false });
  });

  it('stays home when an open popover is elsewhere', () => {
    const away: FloatingRect = { left: 20, top: 20, right: 300, bottom: 200 };
    expect(placeToasts(VIEW, STACK, HOME, [away])).toEqual({ kind: 'placed', ...HOME, moved: false });
  });

  it('moves left of a popover it would cover, on the same baseline', () => {
    const p = placeToasts(VIEW, STACK, HOME, [ENGINE_POPOVER]);
    expect(p.kind).toBe('placed');
    if (p.kind !== 'placed') return;
    expect(p.moved).toBe(true);
    expect(p.bottom).toBe(HOME.bottom);
    const r = stackRect(p.right, p.bottom);
    expect(overlaps(r, ENGINE_POPOVER)).toBe(false);
    expect(r.right).toBe(ENGINE_POPOVER.left - TOAST_GAP);
  });

  it('goes above the popover when there is no room on its left', () => {
    const narrow = { width: 700, height: 900 };
    const popover: FloatingRect = { left: 300, top: 600, right: 690, bottom: 870 };
    const p = placeToasts(narrow, STACK, HOME, [popover]);
    expect(p.kind).toBe('placed');
    if (p.kind !== 'placed') return;
    expect(p.right).toBe(HOME.right);
    expect(p.bottom).toBe(narrow.height - popover.top + TOAST_GAP);
  });

  it('waits when the popover fills the space it could use', () => {
    const small = { width: 500, height: 400 };
    const popover: FloatingRect = { left: 10, top: 10, right: 490, bottom: 390 };
    expect(placeToasts(small, STACK, HOME, [popover])).toEqual({ kind: 'deferred' });
  });

  it('never lands on a second popover while avoiding the first', () => {
    const second: FloatingRect = { left: 700, top: 700, right: 1090, bottom: 880 };
    const p = placeToasts(VIEW, STACK, HOME, [ENGINE_POPOVER, second]);
    expect(p.kind).toBe('placed');
    if (p.kind !== 'placed') return;
    const r = stackRect(p.right, p.bottom);
    expect(overlaps(r, ENGINE_POPOVER)).toBe(false);
    expect(overlaps(r, second)).toBe(false);
  });

  it('anchors above the status bar, right edges aligned', () => {
    const bar: FloatingRect = { left: 0, top: 876, right: 1440, bottom: 900 };
    expect(insetsAbove(VIEW, bar, 12)).toEqual({ right: 12, bottom: 24 + TOAST_GAP });
  });
});

// ---------------------------------------------------------------------------------------------

function box(el: HTMLElement, rect: FloatingRect): void {
  el.getBoundingClientRect = () =>
    DOMRect.fromRect({ x: rect.left, y: rect.top, width: rect.right - rect.left, height: rect.bottom - rect.top });
}

function sized(el: HTMLElement, width: number, height: number): void {
  Object.defineProperty(el, 'offsetWidth', { configurable: true, get: () => width });
  Object.defineProperty(el, 'offsetHeight', { configurable: true, get: () => height });
}

describe('ToastRegion beside an open popover', () => {
  const cleanups: (() => void)[] = [];
  afterEach(() => {
    for (const c of cleanups.splice(0)) c();
  });

  function setup() {
    window.innerWidth = VIEW.width;
    window.innerHeight = VIEW.height;
    const queue = createToastQueue();
    render(<ToastRegion queue={queue} />);
    const region = screen.getByRole('region', { name: 'Notifications' });
    sized(region, STACK.width, STACK.height);
    act(() => {
      queue.push({ severity: 'info', message: 'Switched to low effects to keep the interface smooth.' });
    });
    return { queue, region };
  }

  function openPopover(rect: FloatingRect): () => void {
    const layer = document.createElement('div');
    document.body.append(layer);
    box(layer, rect);
    let unregister = (): void => undefined;
    act(() => {
      unregister = registerFloating(layer);
    });
    const close = (): void => {
      act(() => {
        unregister();
      });
      layer.remove();
    };
    cleanups.push(close);
    return close;
  }

  function regionRect(region: HTMLElement): FloatingRect {
    const right = VIEW.width - Number.parseFloat(region.style.right);
    const bottom = VIEW.height - Number.parseFloat(region.style.bottom);
    return { left: right - STACK.width, top: bottom - STACK.height, right, bottom };
  }

  it('sits home, then moves so its rect never intersects the open popover, then returns', () => {
    const { region } = setup();
    expect(region).toHaveAttribute('data-placement', 'home');
    const close = openPopover(ENGINE_POPOVER);
    expect(openFloatingRects()).toHaveLength(1);
    expect(region).toHaveAttribute('data-placement', 'beside-popover');
    expect(overlaps(regionRect(region), ENGINE_POPOVER)).toBe(false);
    close();
    expect(region).toHaveAttribute('data-placement', 'home');
    expect(region.style.right).toBe('16px');
  });

  it('waits hidden and paused while a popover leaves no room, and shows again when it closes', () => {
    window.innerWidth = 500;
    window.innerHeight = 400;
    const queue = createToastQueue();
    render(<ToastRegion queue={queue} />);
    const region = screen.getByRole('region', { name: 'Notifications', hidden: true });
    sized(region, STACK.width, STACK.height);
    act(() => {
      queue.push({ severity: 'info', message: 'Held back' });
    });
    const close = openPopover({ left: 10, top: 10, right: 490, bottom: 390 });
    expect(region).toHaveAttribute('data-placement', 'deferred');
    expect(region.style.visibility).toBe('hidden');
    close();
    expect(region).toHaveAttribute('data-placement', 'home');
    expect(region.style.visibility).toBe('');
    expect(screen.getByText('Held back')).toBeInTheDocument();
  });
});
