/**
 * Key chords (07 §22.2): parsing, normalisation, matching and display.
 *
 * A chord is written `Mod+Shift+K`: modifiers in the fixed order
 * `Mod`, `Alt`, `Shift`, then one key. `Mod` is the platform's command
 * modifier (Ctrl on Windows/Linux, ⌘ on macOS, 07 §22.2 "macOS uses Cmd for
 * Ctrl"). Letter keys are upper-case, named keys use `KeyboardEvent.key`
 * names (`Escape`, `Enter`, `F11`, `ArrowUp`) except the space bar (`Space`).
 *
 * Symbol keys are matched by the character they produce, so `?` is `?` on
 * every layout and Shift is implied by it (never written `Shift+/`).
 */

export type KeyChord = string;

export interface ChordParts {
  readonly mod: boolean;
  readonly alt: boolean;
  readonly shift: boolean;
  /** Canonical key name (`K`, `1`, `?`, `` ` ``, `Escape`, `Space`, `F11`, …). */
  readonly key: string;
}

/** The subset of a `KeyboardEvent` the resolver reads (tests build these directly). */
export interface KeyEventLike {
  readonly key: string;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly altKey: boolean;
  readonly shiftKey: boolean;
}

export type Platform = 'mac' | 'other';

const NAMED_KEYS: Readonly<Record<string, string>> = {
  esc: 'Escape',
  escape: 'Escape',
  enter: 'Enter',
  return: 'Enter',
  tab: 'Tab',
  space: 'Space',
  backspace: 'Backspace',
  delete: 'Delete',
  del: 'Delete',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
  up: 'ArrowUp',
  down: 'ArrowDown',
  left: 'ArrowLeft',
  right: 'ArrowRight',
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  contextmenu: 'ContextMenu',
};

/** Keys that produce no character: Shift is part of the chord for them. */
function isNamedKey(key: string): boolean {
  return key.length > 1;
}

function isLetter(key: string): boolean {
  return /^[A-Z]$/.test(key);
}

/** Canonical key name for a chord token or a `KeyboardEvent.key`. */
export function canonicalKey(raw: string): string | null {
  if (raw === ' ') return 'Space';
  if (raw === '') return null;
  if (raw.length === 1) return raw.toUpperCase();
  const lower = raw.toLowerCase();
  const named = NAMED_KEYS[lower];
  if (named !== undefined) return named;
  const fn = /^f([1-9]|1[0-9]|2[0-4])$/.exec(lower);
  if (fn !== null) return `F${fn[1] ?? ''}`;
  return null;
}

/** Parses `Mod+Shift+K`; throws on malformed input (chords are static data, a typo is a bug). */
export function parseChord(text: string): ChordParts {
  // `+` itself as the key: "Mod++".
  const tokens = text.endsWith('++') ? [...text.slice(0, -2).split('+'), '+'] : text.split('+');
  let mod = false;
  let alt = false;
  let shift = false;
  let key: string | null = null;
  for (const [i, token] of tokens.entries()) {
    const t = token.trim();
    const last = i === tokens.length - 1;
    const lower = t.toLowerCase();
    if (!last && (lower === 'mod' || lower === 'ctrl' || lower === 'cmd' || lower === 'meta')) mod = true;
    else if (!last && (lower === 'alt' || lower === 'option')) alt = true;
    else if (!last && lower === 'shift') shift = true;
    else if (last) key = canonicalKey(t);
    else throw new Error(`Invalid key chord "${text}": unknown modifier "${t}"`);
  }
  if (key === null) throw new Error(`Invalid key chord "${text}": missing or unknown key`);
  const k: string = key;
  // A symbol implies its Shift state; "Shift+?" and "?" are the same chord.
  if (!isNamedKey(k) && !isLetter(k) && !/^[0-9]$/.test(k)) shift = false;
  return { mod, alt, shift, key: k };
}

export function formatChordParts(p: ChordParts): KeyChord {
  return [p.mod ? 'Mod' : null, p.alt ? 'Alt' : null, p.shift ? 'Shift' : null, p.key]
    .filter((s): s is string => s !== null)
    .join('+');
}

/** Normalises a chord string (`ctrl+shift+z` → `Mod+Shift+Z`). */
export function normalizeChord(text: string): KeyChord {
  return formatChordParts(parseChord(text));
}

/**
 * The chord of a key event, or null for lone modifier presses. On macOS the
 * command key is `Mod` and Ctrl is ignored as a modifier; elsewhere Ctrl is
 * `Mod` and the Windows/Meta key is ignored.
 */
export function chordFromEvent(e: KeyEventLike, platform: Platform): KeyChord | null {
  if (e.key === 'Control' || e.key === 'Meta' || e.key === 'Alt' || e.key === 'Shift' || e.key === 'AltGraph') {
    return null;
  }
  const key = canonicalKey(e.key);
  if (key === null) return null;
  const mod = platform === 'mac' ? e.metaKey : e.ctrlKey;
  // Shift only counts for letters, digits and named keys (it is implied by symbols).
  const shift = e.shiftKey && (isNamedKey(key) || isLetter(key) || /^[0-9]$/.test(key));
  return formatChordParts({ mod, alt: e.altKey, shift, key });
}

/** True for chords that carry Mod or Alt (safe to handle while typing in a text field). */
export function isCommandChord(chord: KeyChord): boolean {
  const p = parseChord(chord);
  return p.mod || p.alt || /^F([1-9]|1[0-9]|2[0-4])$/.test(p.key);
}

const MAC_SYMBOLS: Readonly<Record<string, string>> = {
  Escape: 'Esc',
  Enter: '↩',
  Space: 'Space',
  Backspace: '⌫',
  Delete: '⌦',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
};

/** Human-readable chord: `⌘⇧Z` on macOS, `Ctrl+Shift+Z` elsewhere. */
export function displayChord(chord: KeyChord, platform: Platform): string {
  const p = parseChord(chord);
  if (platform === 'mac') {
    return `${p.mod ? '⌘' : ''}${p.alt ? '⌥' : ''}${p.shift ? '⇧' : ''}${MAC_SYMBOLS[p.key] ?? p.key}`;
  }
  const key = p.key === 'Escape' ? 'Esc' : p.key;
  return [p.mod ? 'Ctrl' : null, p.alt ? 'Alt' : null, p.shift ? 'Shift' : null, key]
    .filter((s): s is string => s !== null)
    .join('+');
}

/** Platform detection (User-Agent Client Hints when available). */
export function detectPlatform(given?: Pick<Navigator, 'platform' | 'userAgent'>): Platform {
  const nav = given ?? (typeof navigator === 'undefined' ? undefined : navigator);
  if (nav === undefined) return 'other';
  const hinted = (nav as { userAgentData?: { platform?: string } }).userAgentData?.platform;
  const text = `${hinted ?? ''} ${nav.platform} ${nav.userAgent}`;
  return /mac|iphone|ipad|ipod/i.test(text) ? 'mac' : 'other';
}

const TEXT_INPUT_TYPES = new Set([
  'text',
  'search',
  'url',
  'tel',
  'email',
  'password',
  'number',
  'date',
  'datetime-local',
  'month',
  'time',
  'week',
]);

/** True when key presses go to a text editing control (07 §22.2: Space etc. are not shortcuts there). */
export function isTextEditingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) return true;
  if (target instanceof HTMLInputElement) return TEXT_INPUT_TYPES.has(target.type);
  if (target instanceof HTMLElement && target.isContentEditable) return true;
  return target.closest('[contenteditable=""], [contenteditable="true"]') !== null;
}

const ACTIVATING_ROLES = new Set([
  'button',
  'tab',
  'menuitem',
  'menuitemcheckbox',
  'menuitemradio',
  'option',
  'checkbox',
  'radio',
  'switch',
  'slider',
  'gridcell',
  'link',
]);

/**
 * True when the focused control uses this unmodified key itself (Space/Enter
 * activate buttons, arrows move sliders and tabs), so a global single-key
 * shortcut must not steal it.
 */
export function isKeyOwnedByTarget(target: EventTarget | null, chord: KeyChord): boolean {
  if (!(target instanceof Element)) return false;
  const p = parseChord(chord);
  if (p.mod || p.alt) return false;
  const owned =
    p.key === 'Space' ||
    p.key === 'Enter' ||
    p.key.startsWith('Arrow') ||
    p.key === 'Home' ||
    p.key === 'End' ||
    p.key === 'PageUp' ||
    p.key === 'PageDown';
  if (!owned) return false;
  if (target instanceof HTMLButtonElement || target instanceof HTMLAnchorElement) return true;
  const role = target.getAttribute('role');
  return role !== null && ACTIVATING_ROLES.has(role);
}
