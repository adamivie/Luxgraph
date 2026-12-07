/**
 * `@/design` — the visual design system (07 §7): tokens, CSS variables,
 * recipes, glass/glow primitives and widgets. The only place colours, shadows
 * and filters are defined (lint-enforced). May depend on `@/router` only (for
 * links on the `/design` page).
 * Owner: design-system agent (docs/dev/M1b-frontend.md).
 */
import './global.css';

export { glassFloating, glassPanel, raisedCard, well } from './recipes.css';
export { type Theme, themeFromTokens } from './theme';
export { vars } from './tokens.css';
export { type ElevationLevel, elevationOrder, type PortColor, type StateColor, type Tokens, tokens } from './tokens';
