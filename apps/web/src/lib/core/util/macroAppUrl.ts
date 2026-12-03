import { configuredAppOrigin } from '@core/constant/brand';

const LOCALHOST = 'localhost';
// The upstream hosted dev app, paired with localhost for local development.
const DEV_HOST = 'dev.macro.com';

function cleanHostname(hostname: string): string {
  // Strip only a leading `www.` (parity with the Rust `strip_prefix("www.")`);
  // a bare `replace('www.', '')` would also collapse a mid-string occurrence,
  // e.g. `app.www.com` -> `app.com`, letting a foreign host masquerade as an
  // app one.
  return hostname.toLowerCase().replace(/^www\./, '');
}

/**
 * Hostnames whose `/app` links are this app's: the configured app origin
 * (`VITE_APP_ORIGIN`) plus any `VITE_APP_LINK_HOSTS`.
 */
function configuredAppHostnames(): string[] {
  const hosts: string[] = [];
  if (import.meta.env.VITE_APP_ORIGIN) {
    try {
      hosts.push(cleanHostname(new URL(configuredAppOrigin()).hostname));
    } catch {
      // An invalid origin adds no host.
    }
  }
  const extra: string | undefined = import.meta.env.VITE_APP_LINK_HOSTS;
  for (const host of extra?.split(',') ?? []) {
    if (host.trim()) hosts.push(cleanHostname(host.trim()));
  }
  return hosts;
}

export function isValidMacroAppHostname(hostname: string): boolean {
  const current = cleanHostname(window.location.hostname);
  const target = cleanHostname(hostname);
  if (current === target) {
    return true;
  }
  if (
    (target === DEV_HOST && current === LOCALHOST) ||
    (target === LOCALHOST && current === DEV_HOST)
  ) {
    return true;
  }
  const appHosts = configuredAppHostnames();
  return appHosts.includes(target) && appHosts.includes(current);
}

/**
 * Whether a link host belongs to this app wherever the page runs: the page's
 * own host, a configured app host, or the dev host paired with localhost.
 */
export function isKnownAppHostname(hostname: string): boolean {
  const target = cleanHostname(hostname);
  return (
    isValidMacroAppHostname(hostname) ||
    configuredAppHostnames().includes(target)
  );
}

type InternalAppLink = {
  path: string;
  query: string;
  fragment?: string;
};

/**
 * Parses an absolute URL pointing at the Macro web app (e.g.
 * `https://<app origin>/app/channel/<id>?message=<id>`) into a router path,
 * query and fragment; a booking receipt link keeps its private token in the
 * fragment. Returns null for anything that is not an app `/app` URL.
 * The `/app` prefix is stripped to yield a router-relative path.
 */
export function parseInternalAppLink(url: string): InternalAppLink | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  const pathname = parsed.pathname;
  if (pathname !== '/app' && !pathname.startsWith('/app/')) {
    return null;
  }
  if (!isValidMacroAppHostname(parsed.hostname)) {
    return null;
  }
  return {
    path: pathname.slice('/app'.length) || '/',
    query: parsed.search.slice(1),
    fragment: parsed.hash.slice(1) || undefined,
  };
}
