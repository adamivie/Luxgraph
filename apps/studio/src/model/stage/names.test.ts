import { describe, expect, it } from 'vitest';

import { namesOf, uniqueName } from './names';

describe('uniqueName', () => {
  it('keeps a free base name', () => {
    expect(uniqueName('Matrix', ['Roofline'])).toBe('Matrix');
  });

  it('numbers a taken name from 2, ignoring case like the engine', () => {
    expect(uniqueName('Matrix', ['matrix'])).toBe('Matrix 2');
    expect(uniqueName('Matrix', ['Matrix', 'MATRIX 2', 'Matrix 4'])).toBe('Matrix 3');
  });

  it('always numbers when asked, filling the first free number', () => {
    expect(uniqueName('Group', [], true)).toBe('Group 1');
    // "Group 1" was deleted, two remain: a count-based name ("Group 3") would be free too,
    // but a deleted middle entry must never produce a duplicate.
    expect(uniqueName('Group', ['Group 2', 'Group 3'], true)).toBe('Group 1');
    expect(uniqueName('Group', ['Group 1', 'Group 2'], true)).toBe('Group 3');
  });

  it('reads the names of an entity table', () => {
    expect(namesOf({ a: { name: 'A' }, b: { name: 'B' } })).toEqual(['A', 'B']);
  });
});
