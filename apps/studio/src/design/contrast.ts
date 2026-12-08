import { composite, contrastRatio, oklchToRgb, parseColor, type Rgb, rgbToOklch } from './color';
import { tokens } from './tokens';

/**
 * WCAG AA contrast policy for the design tokens (07 §7.1 VERIFY, §22.1, §27.5,
 * VD-10). Text tokens are checked over every surface they can sit on — the
 * base canvases, wells, each glass fill composited over each base, raised
 * cards on panels — and over worst-case backdrops: glass over the brightest
 * content colour blooming behind it (`contrast.bloomAlpha`; primary and
 * secondary text also at `contrast.bloomAlphaPeak`). Shared by the unit test
 * (which enforces it) and the `/design` page (which shows the ratios).
 */

export interface Surface {
  readonly name: string;
  readonly rgb: Rgb;
}

export interface ContrastCase {
  readonly text: string;
  readonly surface: string;
  readonly ratio: number;
  readonly required: number;
}

const rgb = (c: string): Rgb => parseColor(c).rgb;
const over = (top: string, bottom: Rgb): Rgb => composite(parseColor(top), bottom);

const BASES = [0, 1, 2] as const;
const GLASS = ['fill', 'fillRaised', 'fillFloating', 'fillStrong'] as const;

/** Opaque surfaces text can sit on. */
export function surfaces(): Surface[] {
  const out: Surface[] = [{ name: 'well.fill', rgb: rgb(tokens.color.well.fill) }];
  for (const b of BASES) {
    const base = rgb(tokens.color.base[b]);
    out.push({ name: `base.${String(b)}`, rgb: base });
    for (const g of GLASS) out.push({ name: `glass.${g} / base.${String(b)}`, rgb: over(tokens.color.glass[g], base) });
    out.push({
      name: `glass.fillRaised / glass.fill / base.${String(b)}`,
      rgb: over(tokens.color.glass.fillRaised, over(tokens.color.glass.fill, base)),
    });
  }
  for (const g of ['lowFx', 'lowFxRaised', 'lowFxFloating'] as const)
    out.push({ name: `glass.${g}`, rgb: rgb(tokens.color.glass[g]) });
  return out;
}

/** Each glass surface over each content colour blooming at `alpha` over base.0 (worst case under translucent glass). */
export function bloomSurfaces(alpha: number): Surface[] {
  const base = rgb(tokens.color.base[0]);
  const out: Surface[] = [];
  tokens.color.content.forEach((c, i) => {
    const backdrop = composite({ rgb: rgb(c), alpha }, base);
    const at = `content.${String(i)}@${String(alpha)}`;
    for (const g of ['fill', 'fillFloating', 'fillStrong'] as const) {
      out.push({ name: `glass.${g} / ${at}`, rgb: over(tokens.color.glass[g], backdrop) });
    }
    // Raised cards have no blur of their own: they sit on a panel (07 §7.2).
    out.push({
      name: `glass.fillRaised / glass.fill / ${at}`,
      rgb: over(tokens.color.glass.fillRaised, over(tokens.color.glass.fill, backdrop)),
    });
  });
  return out;
}

const TEXT = ['primary', 'secondary', 'muted'] as const;

/** Syntax colours drawn as text (the rest are translucent backgrounds). */
export const SYNTAX_TEXT = [
  'keyword',
  'type',
  'attribute',
  'function',
  'builtin',
  'prelude',
  'number',
  'string',
  'comment',
  'directive',
  'directiveMarker',
  'definition',
  'variable',
  'punctuation',
  'invalid',
] as const;

export function contrastCases(): ContrastCase[] {
  const body = tokens.contrast.body;
  const cases: ContrastCase[] = [];
  const check = (text: string, color: string, list: readonly Surface[]): void => {
    for (const s of list)
      cases.push({ text, surface: s.name, ratio: contrastRatio(rgb(color), s.rgb), required: body });
  };
  for (const t of TEXT) {
    check(`text.${t}`, tokens.color.text[t], surfaces());
    check(`text.${t}`, tokens.color.text[t], bloomSurfaces(tokens.contrast.bloomAlpha));
  }
  for (const t of ['primary', 'secondary'] as const) {
    check(`text.${t}`, tokens.color.text[t], bloomSurfaces(tokens.contrast.bloomAlphaPeak));
  }
  // Dark text on luminous fills (badges, the FROZEN tag, chips with labels).
  const fills: Surface[] = [
    { name: 'accent.ui', rgb: rgb(tokens.color.accent.ui) },
    ...(['ok', 'warn', 'info', 'live', 'queued', 'error'] as const).map((k) => ({
      name: `state.${k}`,
      rgb: rgb(tokens.color.state[k]),
    })),
    { name: 'text.secondary', rgb: rgb(tokens.color.text.secondary) },
  ];
  check('text.onAccent', tokens.color.text.onAccent, fills);
  // Clip pad names on every content colour, stopped and playing (07 §7.3 tile fills).
  const padSurfaces: Surface[] = tokens.color.content.flatMap((c, i) =>
    (['stoppedL', 'playingL'] as const).map((k) => ({
      name: `pad ${k} content.${String(i)}`,
      rgb: oklchToRgb({ ...rgbToOklch(rgb(c)), l: tokens.pad[k] }),
    })),
  );
  check('text.primary', tokens.color.text.primary, padSurfaces);
  // WGSL editor syntax colours (M1c-B3) on the editor well and on nested glass (the expanded editor).
  const codeSurfaces: Surface[] = [
    { name: 'well.fill', rgb: rgb(tokens.color.well.fill) },
    ...BASES.map((b) => ({
      name: `glass.fillStrong / base.${String(b)}`,
      rgb: over(tokens.color.glass.fillStrong, rgb(tokens.color.base[b])),
    })),
    { name: 'glass.lowFx', rgb: rgb(tokens.color.glass.lowFx) },
  ];
  for (const k of SYNTAX_TEXT) check(`syntax.${k}`, tokens.color.syntax[k], codeSurfaces);
  return cases;
}
