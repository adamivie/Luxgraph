import { describe, expect, it } from 'vitest';

import { matchRoute } from './match';

describe('matchRoute', () => {
  const routes = [{ path: '/' }, { path: '/design' }] as const;
  it('matches exact normalised paths', () => {
    expect(matchRoute(routes, '/')).toBe(routes[0]);
    expect(matchRoute(routes, '/design/')).toBe(routes[1]);
    expect(matchRoute(routes, '/design?x')).toBe(routes[1]);
  });
  it('returns undefined when nothing matches', () => {
    expect(matchRoute(routes, '/designer')).toBeUndefined();
  });
});
