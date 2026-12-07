/**
 * Command registry (07 §6.4): every user action is a registered `UiAction`,
 * used by menus, shortcuts, the search palette, show-mode buttons and tests.
 *
 * - Enablement: `when(ctx)` and `permission` (checked against the session's
 *   permissions, 01 §15.2, with `live.*`-style wildcards).
 * - Keys: `defaultKeys`, overridable per action (rebinding in prefs, 07 §22.2).
 *   The resolver applies scope precedence (focused widget > panel > mode >
 *   global): widgets and panels handle their own keys before the event reaches
 *   the window, so here a mode-scoped binding wins over a global one; within a
 *   scope the first enabled action wins.
 * - Conflicts: two actions bound to the same chord in overlapping scopes are
 *   reported by {@link CommandRegistry.conflicts} (prefs editing shows them).
 */

import { type WorkspaceMode } from '@/state';

import { type KeyChord, normalizeChord } from './keys';

export type ActionGroup =
  | 'file'
  | 'edit'
  | 'view'
  | 'graph'
  | 'stage'
  | 'session'
  | 'mixer'
  | 'arrange'
  | 'output'
  | 'safety'
  | 'help';

/** What actions see when deciding enablement and when running. */
export interface ActionCtx {
  readonly mode: WorkspaceMode;
  /** True while the engine session is established (`live`, `syncing`, `resyncing`). */
  readonly connected: boolean;
  /** Session permissions from `session.hello` (empty when not connected). */
  readonly permissions: readonly string[];
  readonly canUndo: boolean;
  readonly canRedo: boolean;
}

export type ActionScope = 'global' | WorkspaceMode;

export interface UiAction {
  /** `group.verb`, e.g. `edit.undo`, `output.blackout`. */
  readonly id: string;
  readonly label: string;
  readonly group: ActionGroup;
  /** Extra search terms for the palette. */
  readonly keywords?: readonly string[];
  readonly when?: (ctx: ActionCtx) => boolean;
  readonly run: (ctx: ActionCtx, args?: unknown) => void | Promise<void>;
  readonly defaultKeys?: readonly KeyChord[];
  /** Where the key binding applies: global (default), one mode or several modes. */
  readonly scope?: ActionScope | readonly WorkspaceMode[];
  /** 07 §19.4 danger model. */
  readonly danger?: 'none' | 'confirm' | 'hold';
  /** Hidden from the palette and refused when the session lacks it. */
  readonly permission?: string;
  /** Also fires while a text field has focus (only sensible for Mod/Alt chords). */
  readonly inTextInput?: boolean;
  /** Not listed in the palette (e.g. the palette's own toggle). */
  readonly hidden?: boolean;
}

export interface KeyConflict {
  readonly chord: KeyChord;
  readonly actions: readonly string[];
}

export type RunOutcome = 'ran' | 'disabled' | 'unknown';

/** `live.*` grants `live.set`; `*` grants everything. */
export function hasPermission(granted: readonly string[], needed: string): boolean {
  return granted.some((g) => g === needed || g === '*' || (g.endsWith('.*') && needed.startsWith(g.slice(0, -1))));
}

export class CommandRegistry {
  private readonly actions = new Map<string, UiAction>();
  private overrides = new Map<string, readonly KeyChord[]>();
  private readonly listeners = new Set<() => void>();
  private version = 0;
  /** chord → action ids in registration order (rebuilt lazily). */
  private keyIndex: Map<KeyChord, string[]> | null = null;

  /** Registers actions; returns the function that removes them again. Ids must be unique. */
  register(actions: UiAction | readonly UiAction[]): () => void {
    const list = Array.isArray(actions) ? (actions as readonly UiAction[]) : [actions as UiAction];
    for (const a of list) {
      if (this.actions.has(a.id)) throw new Error(`Action "${a.id}" is already registered`);
      for (const k of a.defaultKeys ?? []) normalizeChord(k); // throws on a malformed chord
    }
    for (const a of list) this.actions.set(a.id, a);
    this.changed();
    return () => {
      let removed = false;
      for (const a of list) {
        if (this.actions.get(a.id) === a) {
          this.actions.delete(a.id);
          removed = true;
        }
      }
      if (removed) this.changed();
    };
  }

  get(id: string): UiAction | undefined {
    return this.actions.get(id);
  }

  list(): readonly UiAction[] {
    return [...this.actions.values()];
  }

  /** Monotonic counter, bumped on every change (for `useSyncExternalStore`). */
  getVersion = (): number => this.version;

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };

  /** User key bindings (prefs): action id → chords; an empty list unbinds. */
  setKeyOverrides(overrides: ReadonlyMap<string, readonly KeyChord[]>): void {
    const next = new Map<string, readonly KeyChord[]>();
    for (const [id, keys] of overrides) next.set(id, keys.map(normalizeChord));
    this.overrides = next;
    this.changed();
  }

  /** Effective chords of an action (override, else defaults), normalised. */
  keysOf(id: string): readonly KeyChord[] {
    const o = this.overrides.get(id);
    if (o !== undefined) return o;
    return (this.actions.get(id)?.defaultKeys ?? []).map(normalizeChord);
  }

  isEnabled(id: string, ctx: ActionCtx): boolean {
    const a = this.actions.get(id);
    if (a === undefined) return false;
    if (a.permission !== undefined && !hasPermission(ctx.permissions, a.permission)) return false;
    return a.when?.(ctx) ?? true;
  }

  /** Visible in the palette for this context (permission granted, not hidden). */
  isListed(a: UiAction, ctx: ActionCtx): boolean {
    if (a.hidden === true) return false;
    return a.permission === undefined || !ctx.connected || hasPermission(ctx.permissions, a.permission);
  }

  /** Runs an action if enabled. Errors from `run` propagate to the caller (which reports them). */
  async run(id: string, ctx: ActionCtx, args?: unknown): Promise<RunOutcome> {
    const a = this.actions.get(id);
    if (a === undefined) return 'unknown';
    if (!this.isEnabled(id, ctx)) return 'disabled';
    await a.run(ctx, args);
    return 'ran';
  }

  /**
   * The action a chord triggers in this context: mode-scoped bindings first,
   * then global ones; disabled actions are skipped so the next candidate gets
   * the key.
   */
  resolveKey(chord: KeyChord, ctx: ActionCtx): UiAction | null {
    const ids = this.index().get(chord) ?? [];
    const candidates = ids
      .map((id) => this.actions.get(id))
      .filter((a): a is UiAction => a !== undefined && appliesIn(a, ctx.mode));
    candidates.sort((a, b) => scopeRank(a) - scopeRank(b));
    return candidates.find((a) => this.isEnabled(a.id, ctx)) ?? null;
  }

  /** Chords bound to more than one action whose scopes overlap. */
  conflicts(): readonly KeyConflict[] {
    const out: KeyConflict[] = [];
    for (const [chord, ids] of this.index()) {
      if (ids.length < 2) continue;
      const clashing = ids.filter((id, i) =>
        ids.some((other, j) => j !== i && scopesOverlap(this.actions.get(id), this.actions.get(other))),
      );
      if (clashing.length > 1) out.push({ chord, actions: clashing });
    }
    return out;
  }

  private index(): Map<KeyChord, string[]> {
    if (this.keyIndex !== null) return this.keyIndex;
    const idx = new Map<KeyChord, string[]>();
    for (const a of this.actions.values()) {
      for (const k of this.keysOf(a.id)) {
        const list = idx.get(k);
        if (list === undefined) idx.set(k, [a.id]);
        else list.push(a.id);
      }
    }
    this.keyIndex = idx;
    return idx;
  }

  private changed(): void {
    this.keyIndex = null;
    this.version++;
    for (const l of [...this.listeners]) l();
  }
}

/** The modes an action's key binding is limited to, or null for global. */
function modesOf(a: UiAction): readonly WorkspaceMode[] | null {
  const s = a.scope;
  if (s === undefined || s === 'global') return null;
  return typeof s === 'string' ? [s] : s;
}

function appliesIn(a: UiAction, mode: WorkspaceMode): boolean {
  const modes = modesOf(a);
  return modes === null || modes.includes(mode);
}

function scopeRank(a: UiAction): number {
  return modesOf(a) === null ? 1 : 0;
}

function scopesOverlap(a: UiAction | undefined, b: UiAction | undefined): boolean {
  if (a === undefined || b === undefined) return false;
  const ma = modesOf(a);
  const mb = modesOf(b);
  // A mode binding shadows a global one on purpose (precedence); only same-level scopes clash.
  if (ma === null || mb === null) return ma === mb;
  return ma.some((m) => mb.includes(m));
}
