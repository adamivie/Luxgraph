/**
 * Inline values for vanilla-extract `createVar`s (`var(--x)` → `{'--x': value}`),
 * so per-node data (category accent, port colour) reaches the static CSS
 * without a style recomputation per card.
 *
 * Owner: canvas agent.
 */

import { type CSSProperties } from 'react';

export type InlineVars = CSSProperties & Readonly<Record<`--${string}`, string | number>>;

/** The custom-property name of a `createVar` reference. */
export function varName(ref: string): `--${string}` {
  const m = /^var\((--[^,)]+)/.exec(ref);
  return (m?.[1] ?? '--invalid') as `--${string}`;
}

/** A style object setting each `[var, value]` pair, merged over `base`. */
export function inlineVars(entries: readonly (readonly [string, string])[], base: CSSProperties = {}): InlineVars {
  const out: Record<string, string | number> = {};
  for (const [ref, value] of entries) out[varName(ref)] = value;
  return { ...base, ...out };
}
