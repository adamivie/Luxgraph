import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { collapseValue, fitLevel, overflows, spareWidth } from './useFitLevel';

const LEVELS = ['values', 'modeMenu', 'compactTransport', 'ledOnly', 'minimal'] as const;
const SAVINGS = [60, 80, 200, 90, 100];

type Row = HTMLElement & { box: number; natural: number };

/**
 * A flex row with a zero-basis spacer whose natural content width depends on the levels in
 * effect: each level saves `savings[i]` px. jsdom does no layout, so the browser's widths are
 * modelled: `scrollWidth` is never less than the box, the spacer takes what is left over
 * (jsdom's computed style has no flex properties: the spacer's `flex-grow` is stubbed).
 */
function row(box: number, natural: number, savings: readonly number[] = SAVINGS): Row {
  const el = document.createElement('header') as Row;
  el.box = box;
  el.natural = natural;
  const content = (): number => {
    const n = (el.getAttribute('data-collapse') ?? '').split(' ').filter((s) => s !== '').length;
    return el.natural - savings.slice(0, n).reduce((a, b) => a + b, 0);
  };
  Object.defineProperty(el, 'clientWidth', { get: () => el.box });
  Object.defineProperty(el, 'scrollWidth', { get: () => Math.max(el.box, content()) });
  const spacer = document.createElement('span');
  spacer.dataset['grow'] = '1';
  spacer.getBoundingClientRect = () => ({ width: Math.max(0, el.box - content()) }) as DOMRect;
  el.append(document.createElement('span'), spacer);
  return el;
}

describe('fitLevel (measured top bar degradation, C1 §6.4)', () => {
  beforeEach(() => {
    const real = window.getComputedStyle.bind(window);
    vi.spyOn(window, 'getComputedStyle').mockImplementation((el, pseudo) => {
      const style = real(el, pseudo);
      if (!(el instanceof HTMLElement) || el.dataset['grow'] === undefined) return style;
      return new Proxy(style, {
        get: (target, prop) =>
          prop === 'getPropertyValue'
            ? (name: string) => (name === 'flex-grow' ? '1' : target.getPropertyValue(name))
            : (Reflect.get(target, prop) as unknown),
      });
    });
  });
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('lists the levels in effect, cumulatively', () => {
    expect(collapseValue(LEVELS, 0)).toBe('');
    expect(collapseValue(LEVELS, 2)).toBe('values modeMenu');
    expect(collapseValue(LEVELS, 9)).toBe(LEVELS.join(' '));
  });

  it('takes no level when the row fits as it is', () => {
    const el = row(1422, 1300);
    expect(fitLevel(el, LEVELS, 0)).toBe(0);
    expect(el.getAttribute('data-collapse')).toBe('');
  });

  it('takes the fewest levels that make an overflowing row fit, even a few px over', () => {
    // The CI image's fonts: the full bar is 1432 px in a 1422 px box.
    const el = row(1422, 1432);
    expect(fitLevel(el, LEVELS, 0)).toBe(1);
    expect(el.getAttribute('data-collapse')).toBe('values');
    expect(overflows(el, 2)).toBe(false);
  });

  it('tolerates a focus ring of overflow', () => {
    expect(fitLevel(row(1422, 1424), LEVELS, 0)).toBe(0);
  });

  it('keeps every level when even the last does not fit', () => {
    expect(fitLevel(row(400, 1432), LEVELS, 0)).toBe(LEVELS.length);
  });

  it('measures room to spare from the spacer', () => {
    const el = row(1422, 1300);
    expect(spareWidth(el)).toBe(122);
    expect(spareWidth(document.createElement('div'))).toBeNull();
  });

  it('gives levels back as the row widens, only with room to spare (no flapping)', () => {
    const el = row(1000, 1432);
    // 1432 → 1372 → 1292 → 1092 → 1002 (2 px over: within the tolerance).
    let n = fitLevel(el, LEVELS, 0);
    expect(n).toBe(4);
    // Widening by less than the level's saving plus the slack keeps it.
    el.box = 1095;
    n = fitLevel(el, LEVELS, n);
    expect(n).toBe(4);
    // Level 3 would fit with 18 px to spare: less than the 24 px slack, so level 4 stays.
    el.box = 1110;
    n = fitLevel(el, LEVELS, n);
    expect(n).toBe(4);
    // Enough room for level 3 with 24 px to spare.
    el.box = 1116;
    n = fitLevel(el, LEVELS, n);
    expect(n).toBe(3);
    // A value one digit wider (8 px) does not flap the row back.
    el.natural += 8;
    expect(fitLevel(el, LEVELS, n)).toBe(3);
    // All the way back when the window is wide again.
    el.box = 1600;
    el.natural = 1432;
    expect(fitLevel(el, LEVELS, 3)).toBe(0);
    expect(el.getAttribute('data-collapse')).toBe('');
  });

  it('writes the level to a separate target while measuring the row', () => {
    const el = row(1000, 1432);
    const bar = document.createElement('header');
    // The levels go to the bar; this modelled row only shrinks with its own attribute, so it
    // keeps overflowing and every level is taken.
    expect(fitLevel(el, LEVELS, 0, {}, bar)).toBe(LEVELS.length);
    expect(bar.getAttribute('data-collapse')).toBe(collapseValue(LEVELS, LEVELS.length));
    expect(el.getAttribute('data-collapse')).toBeNull();
  });

  it('a row without a spacer gives levels back as soon as it fits', () => {
    const el = row(1000, 1432);
    el.lastElementChild?.remove();
    expect(fitLevel(el, LEVELS, 0)).toBe(4);
    el.box = 1093;
    expect(fitLevel(el, LEVELS, 4)).toBe(3);
  });
});
