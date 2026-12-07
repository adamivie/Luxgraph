/**
 * Colour math for the design system (07 §7.1, §7.4, §27.5): parsing token
 * strings, sRGB ↔ linear ↔ OKLab/OKLCh, alpha compositing, WCAG contrast and
 * CIEDE2000. Pure functions, no DOM; shared by the glow driver, the contrast
 * tests and the `/design` page.
 *
 * Conventions: `Rgb` channels are sRGB-encoded in [0, 1] unless a name says
 * `linear`. Alpha is a separate field on `Rgba`.
 */

export type Rgb = readonly [r: number, g: number, b: number];

export interface Rgba {
  readonly rgb: Rgb;
  readonly alpha: number;
}

export interface Oklch {
  readonly l: number;
  readonly c: number;
  /** Hue in degrees, [0, 360). */
  readonly h: number;
}

const clamp01 = (x: number): number => (x < 0 ? 0 : x > 1 ? 1 : x);

const HEX = /^#([0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})$/i;
const RGB_FN = /^rgba?\(\s*([^)]*)\)$/i;

/**
 * Parses the colour notations used in `tokens.ts`: `#rgb[a]`, `#rrggbb[aa]`,
 * `rgb()/rgba()` with comma or space syntax (0–255 channels, alpha 0–1 or %).
 * Throws on anything else so a typo in a token fails loudly in tests.
 */
export function parseColor(input: string): Rgba {
  const text = input.trim();
  const hex = HEX.exec(text);
  if (hex) {
    let digits = hex[1] ?? '';
    if (digits.length <= 4) digits = digits.replace(/[0-9a-f]/gi, (d) => d + d);
    const n = (i: number): number => parseInt(digits.slice(i, i + 2), 16) / 255;
    return { rgb: [n(0), n(2), n(4)], alpha: digits.length === 8 ? n(6) : 1 };
  }
  const fn = RGB_FN.exec(text);
  if (fn) {
    const parts = (fn[1] ?? '')
      .split(/[\s,/]+/)
      .map((p) => p.trim())
      .filter((p) => p !== '');
    if (parts.length === 3 || parts.length === 4) {
      const [r = '', g = '', b = '', a] = parts;
      const channel = (p: string): number => (p.endsWith('%') ? Number(p.slice(0, -1)) / 100 : Number(p) / 255);
      const alpha = a === undefined ? 1 : a.endsWith('%') ? Number(a.slice(0, -1)) / 100 : Number(a);
      const values = [channel(r), channel(g), channel(b), alpha];
      if (values.every((v) => Number.isFinite(v))) {
        return {
          rgb: [clamp01(values[0] ?? 0), clamp01(values[1] ?? 0), clamp01(values[2] ?? 0)],
          alpha: clamp01(alpha),
        };
      }
    }
  }
  throw new Error(`Unsupported colour notation: ${input}`);
}

/** `#RRGGBB` (upper case) for an sRGB colour; channels are clamped and rounded. */
export function toHex(rgb: Rgb): string {
  return `#${rgb
    .map((c) =>
      Math.round(clamp01(c) * 255)
        .toString(16)
        .padStart(2, '0'),
    )
    .join('')
    .toUpperCase()}`;
}

/** Space-separated 0–255 channels (`"92 184 255"`), the format of the `--glow-r/g/b` custom properties. */
export function to255(rgb: Rgb): [number, number, number] {
  return [Math.round(clamp01(rgb[0]) * 255), Math.round(clamp01(rgb[1]) * 255), Math.round(clamp01(rgb[2]) * 255)];
}

export function srgbToLinear(c: number): number {
  return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

export function linearToSrgb(c: number): number {
  return c <= 0.0031308 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055;
}

export const rgbToLinear = (rgb: Rgb): Rgb => [srgbToLinear(rgb[0]), srgbToLinear(rgb[1]), srgbToLinear(rgb[2])];
export const linearToRgb = (lin: Rgb): Rgb => [linearToSrgb(lin[0]), linearToSrgb(lin[1]), linearToSrgb(lin[2])];

/** Source-over compositing of `top` onto an opaque `bottom` (in sRGB space, as browsers blend). */
export function composite(top: Rgba, bottom: Rgb): Rgb {
  const a = top.alpha;
  return [
    top.rgb[0] * a + bottom[0] * (1 - a),
    top.rgb[1] * a + bottom[1] * (1 - a),
    top.rgb[2] * a + bottom[2] * (1 - a),
  ];
}

/** WCAG 2.x relative luminance of an sRGB colour. */
export function relativeLuminance(rgb: Rgb): number {
  const [r, g, b] = rgbToLinear(rgb);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG 2.x contrast ratio, ≥ 1. */
export function contrastRatio(a: Rgb, b: Rgb): number {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  const [hi, lo] = la > lb ? [la, lb] : [lb, la];
  return (hi + 0.05) / (lo + 0.05);
}

type Vec3 = readonly [number, number, number];

/** Linear sRGB → OKLab (Björn Ottosson). */
export function linearToOklab(lin: Rgb): Vec3 {
  const l = 0.4122214708 * lin[0] + 0.5363325363 * lin[1] + 0.0514459929 * lin[2];
  const m = 0.2119034982 * lin[0] + 0.6806995451 * lin[1] + 0.1073969566 * lin[2];
  const s = 0.0883024619 * lin[0] + 0.2817188376 * lin[1] + 0.6299787005 * lin[2];
  const l_ = Math.cbrt(l);
  const m_ = Math.cbrt(m);
  const s_ = Math.cbrt(s);
  return [
    0.2104542553 * l_ + 0.793617785 * m_ - 0.0040720468 * s_,
    1.9779984951 * l_ - 2.428592205 * m_ + 0.4505937099 * s_,
    0.0259040371 * l_ + 0.7827717662 * m_ - 0.808675766 * s_,
  ];
}

/** OKLab → linear sRGB (may be out of [0, 1] for out-of-gamut colours). */
export function oklabToLinear(lab: Vec3): Rgb {
  const l_ = lab[0] + 0.3963377774 * lab[1] + 0.2158037573 * lab[2];
  const m_ = lab[0] - 0.1055613458 * lab[1] - 0.0638541728 * lab[2];
  const s_ = lab[0] - 0.0894841775 * lab[1] - 1.291485548 * lab[2];
  const l = l_ ** 3;
  const m = m_ ** 3;
  const s = s_ ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

export function rgbToOklch(rgb: Rgb): Oklch {
  const [l, a, b] = linearToOklab(rgbToLinear(rgb));
  const c = Math.hypot(a, b);
  const h = c < 1e-7 ? 0 : ((Math.atan2(b, a) * 180) / Math.PI + 360) % 360;
  return { l, c, h };
}

/**
 * OKLCh → sRGB, gamut-mapped by reducing chroma (binary search) until the
 * colour fits, which keeps lightness and hue — the CSS Color 4 approach in
 * spirit, without the ΔE tolerance shortcut.
 */
export function oklchToRgb(lch: Oklch): Rgb {
  const toLin = (c: number): Rgb => {
    const rad = (lch.h * Math.PI) / 180;
    return oklabToLinear([lch.l, c * Math.cos(rad), c * Math.sin(rad)]);
  };
  const inGamut = (lin: Rgb): boolean => lin.every((v) => v >= -1e-6 && v <= 1 + 1e-6);
  let lin = toLin(lch.c);
  if (!inGamut(lin)) {
    let lo = 0;
    let hi = lch.c;
    for (let i = 0; i < 24; i += 1) {
      const mid = (lo + hi) / 2;
      if (inGamut(toLin(mid))) lo = mid;
      else hi = mid;
    }
    lin = toLin(lo);
  }
  return linearToRgb([clamp01(lin[0]), clamp01(lin[1]), clamp01(lin[2])]);
}

/** Mix in OKLab (as CSS `color-mix(in oklab, a, b t)` with `t` the share of `b`). */
export function mixOklab(a: Rgb, b: Rgb, t: number): Rgb {
  const la = linearToOklab(rgbToLinear(a));
  const lb = linearToOklab(rgbToLinear(b));
  const k = clamp01(t);
  const lin = oklabToLinear([la[0] + (lb[0] - la[0]) * k, la[1] + (lb[1] - la[1]) * k, la[2] + (lb[2] - la[2]) * k]);
  return linearToRgb([clamp01(lin[0]), clamp01(lin[1]), clamp01(lin[2])]);
}

/** sRGB → CIELAB (D65). */
export function rgbToLab(rgb: Rgb): Vec3 {
  const [r, g, b] = rgbToLinear(rgb);
  const x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
  const y = 0.2126729 * r + 0.7151522 * g + 0.072175 * b;
  const z = (0.0193339 * r + 0.119192 * g + 0.9503041 * b) / 1.08883;
  const f = (t: number): number => (t > 216 / 24389 ? Math.cbrt(t) : ((24389 / 27) * t + 16) / 116);
  const fx = f(x);
  const fy = f(y);
  const fz = f(z);
  return [116 * fy - 16, 500 * (fx - fy), 200 * (fy - fz)];
}

/** CIEDE2000 colour difference between two sRGB colours (07 §7.11 tolerances). */
export function deltaE2000(c1: Rgb, c2: Rgb): number {
  const [L1, a1, b1] = rgbToLab(c1);
  const [L2, a2, b2] = rgbToLab(c2);
  const rad = Math.PI / 180;
  const C1 = Math.hypot(a1, b1);
  const C2 = Math.hypot(a2, b2);
  const Cbar = (C1 + C2) / 2;
  const G = 0.5 * (1 - Math.sqrt(Cbar ** 7 / (Cbar ** 7 + 25 ** 7)));
  const a1p = (1 + G) * a1;
  const a2p = (1 + G) * a2;
  const C1p = Math.hypot(a1p, b1);
  const C2p = Math.hypot(a2p, b2);
  const hp = (a: number, b: number): number => (a === 0 && b === 0 ? 0 : (Math.atan2(b, a) / rad + 360) % 360);
  const h1p = hp(a1p, b1);
  const h2p = hp(a2p, b2);
  const dLp = L2 - L1;
  const dCp = C2p - C1p;
  let dhp = 0;
  if (C1p * C2p !== 0) {
    dhp = h2p - h1p;
    if (dhp > 180) dhp -= 360;
    else if (dhp < -180) dhp += 360;
  }
  const dHp = 2 * Math.sqrt(C1p * C2p) * Math.sin((dhp / 2) * rad);
  const Lbp = (L1 + L2) / 2;
  const Cbp = (C1p + C2p) / 2;
  let hbp = h1p + h2p;
  if (C1p * C2p !== 0) {
    if (Math.abs(h1p - h2p) > 180) hbp += h1p + h2p < 360 ? 360 : -360;
    hbp /= 2;
  }
  const T =
    1 -
    0.17 * Math.cos((hbp - 30) * rad) +
    0.24 * Math.cos(2 * hbp * rad) +
    0.32 * Math.cos((3 * hbp + 6) * rad) -
    0.2 * Math.cos((4 * hbp - 63) * rad);
  const dTheta = 30 * Math.exp(-(((hbp - 275) / 25) ** 2));
  const Rc = 2 * Math.sqrt(Cbp ** 7 / (Cbp ** 7 + 25 ** 7));
  const Sl = 1 + (0.015 * (Lbp - 50) ** 2) / Math.sqrt(20 + (Lbp - 50) ** 2);
  const Sc = 1 + 0.045 * Cbp;
  const Sh = 1 + 0.015 * Cbp * T;
  const Rt = -Math.sin(2 * dTheta * rad) * Rc;
  return Math.sqrt((dLp / Sl) ** 2 + (dCp / Sc) ** 2 + (dHp / Sh) ** 2 + Rt * (dCp / Sc) * (dHp / Sh));
}
