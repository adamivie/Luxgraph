// @ts-check
import { isModuleSpecifier, staticText, stylePropertyOf } from './ast.js';
import { findNamedColors, findRawColors, isColorProperty } from './css-values.js';

/**
 * `luxgraph/no-raw-color` (07 §7.1, spine §16): colour literals — hex, colour
 * functions with literal channels, and CSS named colours in colour-bearing
 * properties — are only allowed in `src/design/tokens.ts`. Everything else
 * references tokens (`vars.color.*` from `@/design`).
 *
 * The allowed file is configured in `eslint.config.js` (the rule is simply
 * not enabled for it), so the rule itself has no options.
 *
 * @type {import('eslint').Rule.RuleModule}
 */
const rule = {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow colour literals outside src/design/tokens.ts (use design tokens).',
      url: 'docs/spec/07-studio-ux.md#71-tokens-appsstudiosrcdesigntokensts',
    },
    schema: [],
    messages: {
      rawColor:
        "Raw colour {{found}}: colours come only from src/design/tokens.ts. Use a token (vars.color.* from '@/design') instead (07 §7.1).",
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
      const found = findRawColors(text);
      const prop = stylePropertyOf(node);
      if (prop !== null && isColorProperty(prop)) found.push(...findNamedColors(text));
      if (found.length === 0) return;
      context.report({
        node: /** @type {import('estree').Node} */ (/** @type {unknown} */ (node)),
        messageId: 'rawColor',
        data: { found: [...new Set(found)].map((f) => `'${f}'`).join(', ') },
      });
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
