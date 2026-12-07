import { normalizePath } from './history';

/** A static route: exact path match after normalisation (no parameters yet). */
export interface RouteDef {
  readonly path: string;
}

/** First route whose normalised path equals the normalised `pathname`. */
export function matchRoute<R extends RouteDef>(routes: readonly R[], pathname: string): R | undefined {
  const target = normalizePath(pathname);
  return routes.find((r) => normalizePath(r.path) === target);
}
