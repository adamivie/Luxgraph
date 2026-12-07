/**
 * Forced visual state for the living design page and visual goldens (07 §7.7,
 * VD-3): renders a widget as if hovered / pressed / focused without a real
 * pointer. Never set in the app.
 */
export type DemoState = 'hover' | 'pressed' | 'focus';

/** Physical-control size classes (07 §7.3, §22.1 target sizes: Build ≥ 24 px, touch 44 px, Show 64 px). */
export type ControlSize = 'compact' | 'default' | 'show';

export function cx(...names: readonly (string | false | null | undefined)[]): string {
  return names.filter(Boolean).join(' ');
}

/** `data-*` flag attribute: present (empty) when true, absent otherwise. */
export function flag(on: boolean | undefined): '' | undefined {
  return on === true ? '' : undefined;
}

/**
 * Inline style assigning vanilla-extract `createVar()` variables
 * (`var(--name)` references) — the variable's name is the reference without
 * the `var( … )` wrapper.
 */
export function inlineVars(assignments: readonly (readonly [ref: string, value: string])[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [ref, value] of assignments) out[varName(ref)] = value;
  return out;
}

/** `var(--name)` / `var(--name, fallback)` → `--name` (for `style.setProperty`). */
export function varName(ref: string): string {
  const match = /^var\((--[^,)\s]+)/.exec(ref);
  if (match?.[1] === undefined) throw new Error(`not a CSS variable reference: ${ref}`);
  return match[1];
}
