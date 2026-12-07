// @ts-check
/**
 * Local ESLint plugin `luxgraph` (flat config). Rules:
 *  - `luxgraph/no-raw-color`  — colours only in src/design/tokens.ts (07 §7.1)
 *  - `luxgraph/no-raw-shadow` — shadows/filters only in src/design/recipes.css.ts (07 §7.1)
 */
import noRawColor from './no-raw-color.js';
import noRawShadow from './no-raw-shadow.js';

/** @type {import('eslint').ESLint.Plugin} */
const plugin = {
  meta: { name: 'eslint-plugin-luxgraph', version: '0.1.0' },
  rules: {
    'no-raw-color': noRawColor,
    'no-raw-shadow': noRawShadow,
  },
};

export default plugin;
