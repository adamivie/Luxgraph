import { describe, expect, it } from 'vitest';

import { enginePathProblem, isAbsoluteEnginePath, parseEngineRecent } from './projects';

describe('engine-side project paths', () => {
  it('accepts absolute POSIX, Windows drive and UNC paths', () => {
    for (const p of ['/shows/Demo', 'C:\\Shows\\Demo', 'd:/shows/demo.zip', '\\\\nas\\shows\\Demo'])
      expect(isAbsoluteEnginePath(p)).toBe(true);
    for (const p of ['shows/Demo', './Demo', '~/Demo', 'C:Demo', '']) expect(isAbsoluteEnginePath(p)).toBe(false);
  });

  it('explains what is wrong with a path the engine would not resolve', () => {
    expect(enginePathProblem('  ')).toMatch(/Enter a path/);
    expect(enginePathProblem('~/Shows/Demo')).toMatch(/“~”/);
    expect(enginePathProblem('Shows/Demo')).toMatch(/absolute/);
    expect(enginePathProblem(' /shows/Demo ')).toBeNull();
  });
});

describe('project.list_recent', () => {
  it('reads the engine list (newest first) and rejects other shapes', () => {
    expect(
      parseEngineRecent({
        items: [
          { path: '/shows/B', name: 'B', opened_ms: 2 },
          { path: 3, name: 'bad' },
          { path: '/shows/A', name: 'A', opened_ms: 1 },
        ],
      }),
    ).toEqual([
      { path: '/shows/B', name: 'B' },
      { path: '/shows/A', name: 'A' },
    ]);
    expect(parseEngineRecent(['/shows/A'])).toBeNull();
    expect(parseEngineRecent({})).toBeNull();
  });
});
