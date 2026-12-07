// @ts-check
import { EXPR_PLACEHOLDER, isModuleSpecifier, staticText, stylePropertyOf } from './ast.js';
import {
  SHADOW_PROPERTIES,
  SHADOW_PROPERTIES_KEBAB,
  findFilterFunctions,
  findRawShadowDeclarations,
  isReferenceOnlyValue,
} from './css-values.js';

/**
 * `luxgraph/no-raw-shadow` (07 §7.1): `box-shadow`, `text-shadow`, `filter`
 * and `backdrop-filter` values are composed only in
 * `src/design/recipes.css.ts` (from `tokens.ts`). Elsewhere these properties
 * may only reference tokens/recipes: `vars.shadow.*`, `var(--…)`, `url(#…)`
 * (SVG filter references) or `none`/CSS-wide keywords.
 *
 * Detected anywhere outside the allowed files:
 *  - style objects and vanilla-extract styles: `{ boxShadow: '0 1px 2px …' }`
 *  - JSX attributes: `<g filter="blur(2px)">`
 *  - DOM writes: `el.style.filter = …`, `style.setProperty('box-shadow', …)`
 *  - CSS text in strings: `'box-shadow: 0 0 4px …'`
 *  - literal filter functions in any string: `'blur(18px)'`, `'drop-shadow(…)'`
 *
 * @type {import('eslint').Rule.RuleModule}
 */
const rule = {
  meta: {
    type: 'problem',
    docs: {
      description:
        'Disallow literal box-shadow/text-shadow/filter/backdrop-filter values outside src/design/recipes.css.ts.',
      url: 'docs/spec/07-studio-ux.md#71-tokens-appsstudiosrcdesigntokensts',
    },
    schema: [],
    messages: {
      rawShadow:
        "Literal {{prop}} value {{value}}: shadows and filters are composed only in src/design/recipes.css.ts. Use a recipe or vars.shadow.* from '@/design' (07 §7.1–§7.3).",
      rawFilterFunction:
        "Literal filter function {{value}}: filters are composed only in src/design/recipes.css.ts. Use a recipe from '@/design' (07 §7.2).",
    },
  },
  create(context) {
    /**
     * @param {import('./ast.js').AnyNode} node
     */
    function check(node) {
      const text = staticText(node);
      if (text === null) return;
      const parent = /** @type {import('./ast.js').AnyNode | null | undefined} */ (node['parent']);
      if (isModuleSpecifier(node, parent)) return;
      const estreeNode = /** @type {import('estree').Node} */ (/** @type {unknown} */ (node));
      const display = (/** @type {string} */ value) => `'${value.split(EXPR_PLACEHOLDER).join('${…}')}'`;

      const prop = stylePropertyOf(node);
      if (prop !== null && (SHADOW_PROPERTIES.has(prop) || SHADOW_PROPERTIES_KEBAB.has(prop))) {
        if (!isReferenceOnlyValue(text, EXPR_PLACEHOLDER)) {
          context.report({ node: estreeNode, messageId: 'rawShadow', data: { prop, value: display(text) } });
        }
        return;
      }

      const declarations = findRawShadowDeclarations(text, EXPR_PLACEHOLDER);
      if (declarations.length > 0) {
        const [first = ''] = declarations;
        const colon = first.indexOf(':');
        context.report({
          node: estreeNode,
          messageId: 'rawShadow',
          data: { prop: first.slice(0, colon), value: display(first.slice(colon + 1).trim()) },
        });
        return;
      }

      const filters = findFilterFunctions(text);
      if (filters.length > 0) {
        context.report({ node: estreeNode, messageId: 'rawFilterFunction', data: { value: display(text) } });
      }
    }
    return {
      Literal(node) {
        check(/** @type {import('./ast.js').AnyNode} */ (/** @type {unknown} */ (node)));
      },
      TemplateLiteral(node) {
        check(/** @type {import('./ast.js').AnyNode} */ (/** @type {unknown} */ (node)));
      },
    };
  },
};

export default rule;
