import { describe, expect, it } from 'vitest';

import {
  chordFromEvent,
  displayChord,
  isCommandChord,
  isKeyOwnedByTarget,
  isTextEditingTarget,
  normalizeChord,
  parseChord,
} from './keys';

const ev = (
  key: string,
  mods: Partial<{ ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean }> = {},
) => ({
  key,
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  ...mods,
});

describe('key chords', () => {
  it('normalises modifier order, aliases and key names', () => {
    expect(normalizeChord('shift+mod+k')).toBe('Mod+Shift+K');
    expect(normalizeChord('Ctrl+Alt+Del')).toBe('Mod+Alt+Delete');
    expect(normalizeChord('Mod++')).toBe('Mod++');
    expect(normalizeChord('space')).toBe('Space');
    expect(normalizeChord('f11')).toBe('F11');
    // Symbols imply their Shift state.
    expect(normalizeChord('Shift+?')).toBe('?');
  });

  it('rejects malformed chords', () => {
    expect(() => parseChord('Hyper+K')).toThrow(/unknown modifier/);
    expect(() => parseChord('Mod+')).toThrow();
    expect(() => parseChord('Mod+Nope')).toThrow(/missing or unknown key/);
  });

  it('maps events to chords per platform (Cmd on macOS, Ctrl elsewhere)', () => {
    expect(chordFromEvent(ev('k', { ctrlKey: true }), 'other')).toBe('Mod+K');
    expect(chordFromEvent(ev('k', { ctrlKey: true }), 'mac')).toBe('K');
    expect(chordFromEvent(ev('k', { metaKey: true }), 'mac')).toBe('Mod+K');
    expect(chordFromEvent(ev('Z', { ctrlKey: true, shiftKey: true }), 'other')).toBe('Mod+Shift+Z');
    expect(chordFromEvent(ev('?', { shiftKey: true }), 'other')).toBe('?');
    expect(chordFromEvent(ev(' '), 'other')).toBe('Space');
    expect(chordFromEvent(ev('Escape', { ctrlKey: true, shiftKey: true }), 'other')).toBe('Mod+Shift+Escape');
    expect(chordFromEvent(ev('Shift', { shiftKey: true }), 'other')).toBeNull();
    expect(chordFromEvent(ev('Dead'), 'other')).toBeNull();
  });

  it('displays chords in platform style', () => {
    expect(displayChord('Mod+Shift+Z', 'mac')).toBe('⌘⇧Z');
    expect(displayChord('Mod+Shift+Z', 'other')).toBe('Ctrl+Shift+Z');
    expect(displayChord('Mod+Shift+Escape', 'other')).toBe('Ctrl+Shift+Esc');
    expect(displayChord('ArrowUp', 'mac')).toBe('↑');
  });

  it('classifies command chords (usable while typing)', () => {
    expect(isCommandChord('Mod+K')).toBe(true);
    expect(isCommandChord('F11')).toBe(true);
    expect(isCommandChord('Space')).toBe(false);
    expect(isCommandChord('T')).toBe(false);
  });

  it('detects text editing targets and keys owned by the focused control', () => {
    const input = document.createElement('input');
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    const area = document.createElement('textarea');
    const button = document.createElement('button');
    const slider = document.createElement('div');
    slider.setAttribute('role', 'slider');
    expect(isTextEditingTarget(input)).toBe(true);
    expect(isTextEditingTarget(area)).toBe(true);
    expect(isTextEditingTarget(checkbox)).toBe(false);
    expect(isTextEditingTarget(button)).toBe(false);
    expect(isKeyOwnedByTarget(button, 'Space')).toBe(true);
    expect(isKeyOwnedByTarget(slider, 'ArrowUp')).toBe(true);
    expect(isKeyOwnedByTarget(slider, 'Mod+Z')).toBe(false);
    expect(isKeyOwnedByTarget(document.body, 'Space')).toBe(false);
  });
});
