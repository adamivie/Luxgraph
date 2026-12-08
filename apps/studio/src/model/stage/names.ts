/**
 * Names for new stage entities. The engine refuses a prop, group, canvas or
 * saved selection whose name is already used by another entity of the same
 * kind, compared case-insensitively (03 §6, `ValidationReason::DuplicateName`),
 * so every name the Studio makes up for a new entity goes through
 * {@link uniqueName} against the names that kind already has.
 */

/**
 * `base` if no name in `taken` equals it (ignoring case), else the first free
 * `"<base> <n>"` with `n ≥ 2`. With `numbered`, the result always carries a
 * number: the first free `"<base> <n>"` with `n ≥ 1` (`"Group 1"`, `"Group 2"`, …).
 */
export function uniqueName(base: string, taken: Iterable<string>, numbered = false): string {
  const used = new Set<string>();
  for (const t of taken) used.add(t.toLowerCase());
  if (!numbered && !used.has(base.toLowerCase())) return base;
  for (let n = numbered ? 1 : 2; ; n++) {
    const candidate = `${base} ${String(n)}`;
    if (!used.has(candidate.toLowerCase())) return candidate;
  }
}

/** The names of a table of named entities (`doc.props`, `doc.groups`, …). */
export function namesOf(table: Readonly<Record<string, { readonly name: string }>>): string[] {
  return Object.values(table).map((e) => e.name);
}
