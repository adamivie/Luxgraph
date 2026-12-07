/**
 * Fuzzy matching and ranking for the search palette (07 §6.4).
 *
 * `fuzzyScore` scores a query against one text: every query character must
 * appear in order (case-insensitive). Bonuses for a match at the start, at
 * word starts and for consecutive runs; a penalty for gaps and length. The
 * palette multiplies the best score over an item's texts by a recency and a
 * context boost.
 */

export interface FuzzyMatch {
  readonly score: number;
  /** Indices of matched characters in the text (for highlighting). */
  readonly indices: readonly number[];
}

function isWordStart(text: string, i: number): boolean {
  if (i === 0) return true;
  const prev = text[i - 1] ?? '';
  const cur = text[i] ?? '';
  if (/[\s/._\-:·>]/.test(prev)) return true;
  // camelCase boundary
  return /[a-z]/.test(prev) && /[A-Z]/.test(cur);
}

/** Null when `query` is not a subsequence of `text`. An empty query matches with score 0. */
export function fuzzyScore(query: string, text: string): FuzzyMatch | null {
  const q = query.trim().toLowerCase();
  if (q === '') return { score: 0, indices: [] };
  const t = text.toLowerCase();

  // Exact substring at a word start is the strongest signal; take it when present.
  const sub = t.indexOf(q);
  if (sub >= 0) {
    let at = -1;
    for (let i = sub; i >= 0; i = t.indexOf(q, i + 1)) {
      if (isWordStart(text, i)) {
        at = i;
        break;
      }
    }
    if (at < 0) at = sub;
    const indices = Array.from({ length: q.length }, (_, k) => at + k);
    const startBonus = at === 0 ? 40 : isWordStart(text, at) ? 25 : 8;
    return { score: 100 + startBonus + q.length * 6 - text.length * 0.2, indices };
  }

  // Greedy subsequence, preferring word starts: scan forward, but jump to the next word start
  // that matches when the current char also appears there.
  const indices: number[] = [];
  let ti = 0;
  let score = 0;
  let prev = -2;
  for (const ch of q) {
    let found = -1;
    let wordStartHit = -1;
    for (let i = ti; i < t.length; i++) {
      if (t[i] !== ch) continue;
      if (found < 0) found = i;
      if (isWordStart(text, i)) {
        wordStartHit = i;
        break;
      }
    }
    // Prefer a later word-start hit only if the earliest hit is not consecutive with the previous one.
    const pick = found === prev + 1 ? found : wordStartHit >= 0 ? wordStartHit : found;
    if (pick < 0) return null;
    if (pick === prev + 1) score += 8;
    if (isWordStart(text, pick)) score += 10;
    score -= Math.min(pick - ti, 10) * 0.5;
    indices.push(pick);
    prev = pick;
    ti = pick + 1;
  }
  return { score: score + q.length * 2 - text.length * 0.2, indices };
}

/** Best score over several texts (label, keywords, breadcrumb). */
export function bestScore(query: string, texts: readonly string[]): FuzzyMatch | null {
  let best: FuzzyMatch | null = null;
  texts.forEach((text, i) => {
    const m = fuzzyScore(query, text);
    if (m === null) return;
    // Secondary texts (keywords, paths) count a little less than the label.
    const adjusted = i === 0 ? m : { score: m.score * 0.85, indices: [] };
    if (best === null || adjusted.score > best.score) best = adjusted;
  });
  return best;
}

/**
 * Recency boost: the most recently used item gets ×1.5, decaying to ×1 over
 * the remembered list.
 */
export function recencyBoost(recent: readonly string[], id: string): number {
  const i = recent.indexOf(id);
  if (i < 0) return 1;
  return 1 + 0.5 * (1 - i / Math.max(recent.length, 1));
}

/** Moves `id` to the front of the recent list (bounded). */
export function pushRecent(recent: readonly string[], id: string, max = 20): string[] {
  return [id, ...recent.filter((r) => r !== id)].slice(0, max);
}
