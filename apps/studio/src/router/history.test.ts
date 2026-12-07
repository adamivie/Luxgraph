import { describe, expect, it, vi } from 'vitest';

import { createBrowserHistory, createMemoryHistory, normalizePath, stripBase } from './history';

describe('normalizePath', () => {
  it.each([
    ['', '/'],
    ['/', '/'],
    ['design', '/design'],
    ['/design/', '/design'],
    ['/design//', '/design'],
    ['/design?x=1#y', '/design'],
  ])('%j → %j', (input, out) => {
    expect(normalizePath(input)).toBe(out);
  });
});

describe('stripBase', () => {
  it('strips a deployment base', () => {
    expect(stripBase('/studio/design', '/studio/')).toBe('/design');
    expect(stripBase('/studio/', '/studio/')).toBe('/');
    expect(stripBase('/studio', '/studio/')).toBe('/');
  });
  it('leaves paths alone for the root base or a non-matching prefix', () => {
    expect(stripBase('/design', '/')).toBe('/design');
    expect(stripBase('/studiox/design', '/studio/')).toBe('/studiox/design');
  });
});

describe('createMemoryHistory', () => {
  it('pushes, replaces and notifies subscribers', () => {
    const h = createMemoryHistory('/a');
    const listener = vi.fn();
    const off = h.subscribe(listener);
    h.push('/b/');
    expect(h.getPath()).toBe('/b');
    h.replace('/c');
    expect(h.entries).toEqual(['/a', '/c']);
    expect(listener).toHaveBeenCalledTimes(2);
    off();
    h.push('/d');
    expect(listener).toHaveBeenCalledTimes(2);
  });
});

describe('createBrowserHistory', () => {
  it('reads and writes window.location relative to the base', () => {
    window.history.replaceState(null, '', '/studio/');
    const h = createBrowserHistory('/studio/');
    expect(h.getPath()).toBe('/');
    h.push('/design');
    expect(window.location.pathname).toBe('/studio/design');
    expect(h.getPath()).toBe('/design');
    h.replace('/');
    expect(window.location.pathname).toBe('/studio/');
  });

  it('notifies on popstate only while subscribed', () => {
    window.history.replaceState(null, '', '/');
    const h = createBrowserHistory('/');
    const listener = vi.fn();
    const off = h.subscribe(listener);
    window.dispatchEvent(new PopStateEvent('popstate'));
    expect(listener).toHaveBeenCalledTimes(1);
    off();
    window.dispatchEvent(new PopStateEvent('popstate'));
    expect(listener).toHaveBeenCalledTimes(1);
  });
});
