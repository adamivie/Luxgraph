// @ts-check
/**
 * Pure helpers shared by the `luxgraph/no-raw-color` and `luxgraph/no-raw-shadow`
 * rules. They operate on plain strings so they are unit-testable without ESLint.
 *
 * Spine §16 / 07 §7.1: colours, shadows and filters are defined once in
 * `src/design/tokens.ts` and turned into CSS custom properties and recipes. Any
 * other file may only *reference* them (through `vars.*` or `var(--…)`).
 */

/** CSS colour functions whose literal use is a raw colour. */
const COLOR_FUNCTIONS = ['rgb', 'rgba', 'hsl', 'hsla', 'hwb', 'lab', 'lch', 'oklab', 'oklch', 'color'];

const COLOR_FUNCTION_START = new RegExp(`(?<![\\w-])(${COLOR_FUNCTIONS.join('|')})\\(`, 'gi');

/**
 * `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, not glued to a word, `&#` entity or
 * another `#` on either side.
 */
const HEX_COLOR = /(?<![\w&#])#(?:[0-9a-f]{8}|[0-9a-f]{6}|[0-9a-f]{3,4})(?![\w-])/gi;

const NUMBER = /[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?/gi;

/**
 * The 148 CSS named colours (CSS Color 4 §6.1), lower case. `transparent` and
 * `currentcolor` are deliberately absent: they carry no hue and are allowed.
 */
export const NAMED_COLORS = new Set(
  (
    'aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue ' +
    'blueviolet brown burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk ' +
    'crimson cyan darkblue darkcyan darkgoldenrod darkgray darkgreen darkgrey darkkhaki ' +
    'darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon darkseagreen ' +
    'darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue ' +
    'dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite ' +
    'gold goldenrod gray green greenyellow grey honeydew hotpink indianred indigo ivory khaki ' +
    'lavender lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan ' +
    'lightgoldenrodyellow lightgray lightgreen lightgrey lightpink lightsalmon lightseagreen ' +
    'lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen linen ' +
    'magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen ' +
    'mediumslateblue mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream ' +
    'mistyrose moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid ' +
    'palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum ' +
    'powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown ' +
    'seagreen seashell sienna silver skyblue slateblue slategray slategrey snow springgreen ' +
    'steelblue tan teal thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen'
  ).split(' '),
);

/**
 * Index of the `)` matching the `(` at `open`, or -1 when unbalanced.
 * @param {string} text
 * @param {number} open
 */
function matchParen(text, open) {
  let depth = 0;
  for (let i = open; i < text.length; i += 1) {
    const ch = text[i];
    if (ch === '(') depth += 1;
    else if (ch === ')') {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return -1;
}

/**
 * Removes every `var(…)` (including nested fallbacks) from `text`.
 * @param {string} text
 */
export function stripVarRefs(text) {
  const ref = /(?<![\w-])var\(/gi;
  let out = '';
  let from = 0;
  for (let m = ref.exec(text); m !== null; m = ref.exec(text)) {
    const close = matchParen(text, m.index + m[0].length - 1);
    // Unbalanced: keep the remainder verbatim; it cannot be a valid reference.
    if (close === -1) break;
    out += `${text.slice(from, m.index)} `;
    from = close + 1;
    ref.lastIndex = from;
  }
  return out + text.slice(from);
}

/**
 * Raw colours found in `text`: hex literals, and colour functions with at
 * least three literal numeric channels once `var(…)` references are removed.
 * `rgb(var(--glow-rgb) / calc(0.9 * var(--glow-g)))` and relative colours
 * built from a token (`oklch(from var(--c) l c h / 0.5)`) are token-derived and
 * therefore not raw.
 * @param {string} text
 * @returns {string[]}
 */
export function findRawColors(text) {
  /** @type {string[]} */
  const found = [];
  for (const m of text.matchAll(HEX_COLOR)) found.push(m[0]);
  for (const m of text.matchAll(COLOR_FUNCTION_START)) {
    const open = m.index + m[0].length - 1;
    const close = matchParen(text, open);
    const args = close === -1 ? text.slice(open + 1) : text.slice(open + 1, close);
    const literalPart = stripVarRefs(args);
    const numbers = literalPart.match(NUMBER) ?? [];
    if (numbers.length >= 3) {
      found.push(close === -1 ? text.slice(m.index) : text.slice(m.index, close + 1));
    }
  }
  return found;
}

/**
 * Named colours used as words in a CSS value (`1px solid red` → `red`).
 * Only meaningful for values of colour-bearing properties.
 * @param {string} value
 * @returns {string[]}
 */
export function findNamedColors(value) {
  const words = stripVarRefs(value)
    .replace(/url\([^)]*\)/gi, ' ')
    .split(/[^a-z]+/i)
    .filter(Boolean);
  return words.filter((w) => NAMED_COLORS.has(w.toLowerCase()));
}

/**
 * Whether a camelCase or kebab-case CSS/SVG property name carries a colour.
 * @param {string} name
 */
export function isColorProperty(name) {
  const camel = name
    .replace(/^-+/, '')
    .replace(/-([a-z])/g, (_, c) => String(c).toUpperCase())
    .replace(/^webkit/i, '');
  return /^(color|fill|stroke|background.*|border.*|outline.*|.*Color|boxShadow|textShadow|caret|columnRule.*|textDecoration|textEmphasis.*)$/i.test(
    camel,
  );
}

/** camelCase spellings of properties governed by `no-raw-shadow`. */
export const SHADOW_PROPERTIES = new Set([
  'boxShadow',
  'textShadow',
  'filter',
  'backdropFilter',
  'WebkitBackdropFilter',
  'webkitBackdropFilter',
]);

/** kebab-case spellings of the same properties (CSS text, `setProperty`). */
export const SHADOW_PROPERTIES_KEBAB = new Set([
  'box-shadow',
  'text-shadow',
  'filter',
  'backdrop-filter',
  '-webkit-backdrop-filter',
]);

const ALLOWED_KEYWORDS = new Set(['', 'none', 'inherit', 'initial', 'unset', 'revert', 'revert-layer']);

/**
 * True when a shadow/filter value only references tokens: CSS-wide keywords,
 * `none`, `var(…)` custom properties and `url(…)` references to SVG filters,
 * separated by commas/whitespace. `placeholder` marks interpolated expressions
 * (template literals), which are treated as references.
 * @param {string} value
 * @param {string} [placeholder]
 */
export function isReferenceOnlyValue(value, placeholder) {
  let rest = stripVarRefs(value);
  if (placeholder) rest = rest.split(placeholder).join(' ');
  rest = rest
    .replace(/url\([^)]*\)/gi, ' ')
    .replace(/!important/gi, ' ')
    .replace(/[\s,]+/g, ' ')
    .trim()
    .toLowerCase();
  return rest.split(' ').every((part) => ALLOWED_KEYWORDS.has(part));
}

/** Literal CSS filter functions (`blur(18px)`, `drop-shadow(…)`), wherever they appear. */
const FILTER_FUNCTION =
  /(?<![\w-])(blur|drop-shadow|brightness|contrast|saturate|grayscale|hue-rotate|invert|sepia)\(\s*[-+.\d]/gi;

/**
 * @param {string} text
 * @returns {string[]}
 */
export function findFilterFunctions(text) {
  return [...text.matchAll(FILTER_FUNCTION)].map((m) => m[0]);
}

const CSS_DECLARATION =
  /(?:^|[;{\s])(-webkit-backdrop-filter|backdrop-filter|box-shadow|text-shadow|filter)\s*:\s*([^;}]*)/gi;

/**
 * Shadow/filter declarations written as CSS text (`'box-shadow: 0 0 4px …'`)
 * whose value is not reference-only.
 * @param {string} text
 * @param {string} [placeholder]
 * @returns {string[]}
 */
export function findRawShadowDeclarations(text, placeholder) {
  /** @type {string[]} */
  const found = [];
  for (const m of text.matchAll(CSS_DECLARATION)) {
    const value = m[2] ?? '';
    if (!isReferenceOnlyValue(value, placeholder)) found.push(`${m[1] ?? ''}: ${value.trim()}`);
  }
  return found;
}
