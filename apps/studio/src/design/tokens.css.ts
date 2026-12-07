import { createGlobalTheme } from '@vanilla-extract/css';

import { grainDataUri } from './noise';
import { themeFromTokens } from './theme';
import { tokens } from './tokens';

const theme = themeFromTokens(tokens);

/**
 * Every token as a CSS custom property on `:root` (07 §7.1). Styles reference
 * `vars.*` (typed `var(--…)` strings); nothing else defines colours. The grain
 * tile (07 §7.2 layer 3) is generated from `tokens.noise` at build time.
 */
export const vars = createGlobalTheme(':root', {
  ...theme,
  noise: { ...theme.noise, image: `url("${grainDataUri(tokens.noise.size, tokens.noise.seed)}")` },
});
