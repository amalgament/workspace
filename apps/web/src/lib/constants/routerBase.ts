export const ROUTER_BASE = '/app';

export const ROUTER_BASE_CONCAT = '/app/';

/**
 * Strip the router base from a `location.pathname` (which includes it, e.g.
 * `/app/home`) so it can be compared to — and reused with — the
 * base-relative paths that `navigate()` and route definitions use.
 */
export const toBaseRelative = (pathname: string): string => {
  if (pathname === ROUTER_BASE) return '/';
  if (pathname.startsWith(`${ROUTER_BASE}/`)) {
    return pathname.slice(ROUTER_BASE.length);
  }
  return pathname;
};
