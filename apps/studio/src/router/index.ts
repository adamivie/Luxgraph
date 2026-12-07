/**
 * `@/router` — a tiny typed client-side router (History API, static routes).
 * Framework plumbing only: no dependency on any app module.
 */
export { createBrowserHistory, createMemoryHistory, normalizePath, stripBase, type RouterHistory } from './history';
export { matchRoute, type RouteDef } from './match';
export { Link, type LinkProps, type Navigate, RouterProvider, useNavigate, usePathname } from './Router';
