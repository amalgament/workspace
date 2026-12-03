/**
 * Whether and where this build sends PostHog events. Dependency-free: the
 * Vite build (scripts/posthog-host-guard.ts) and `featureFlags.ts` import it.
 *
 * Events must never reach upstream infrastructure, so a key with no host, or
 * with a Macro host, is refused: the build fails and the app does not start
 * PostHog.
 */

/** Env the build passes in; every value is a string or unset. */
export type PosthogEnv = {
  /** `true` turns PostHog on. Anything else, including unset, keeps it off. */
  VITE_POSTHOG_ENABLED?: string;
  VITE_POSTHOG_API_KEY?: string;
  /** Ingestion origin, e.g. `https://us.i.posthog.com` or our own proxy. */
  VITE_POSTHOG_HOST?: string;
};

export type PosthogHostCheck =
  | { ok: true; host: string }
  | { ok: false; reason: string };

/** Hosts that belong to the upstream app; events must never go there. */
const BLOCKED_HOST = /(^|\.)(macro\.com|macroverse\.[a-z0-9-]+(\.[a-z]+)*)$/i;

/** Checks an ingestion host; returns its origin when it may be used. */
export function checkPosthogHost(raw: string | undefined): PosthogHostCheck {
  const value = raw?.trim() ?? '';
  if (!value) return { ok: false, reason: 'VITE_POSTHOG_HOST is empty' };
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return { ok: false, reason: `VITE_POSTHOG_HOST is not a URL: ${value}` };
  }
  if (url.protocol !== 'https:') {
    return { ok: false, reason: 'VITE_POSTHOG_HOST must use https' };
  }
  if (BLOCKED_HOST.test(url.hostname) || /macroverse/i.test(url.hostname)) {
    return {
      ok: false,
      reason: `VITE_POSTHOG_HOST points at upstream infrastructure: ${url.hostname}`,
    };
  }
  return { ok: true, host: url.origin };
}

/** The build-time check: a key needs a usable host. */
export function checkPosthogBuildEnv(env: PosthogEnv): string | undefined {
  if (!env.VITE_POSTHOG_API_KEY) return undefined;
  const host = checkPosthogHost(env.VITE_POSTHOG_HOST);
  return host.ok ? undefined : host.reason;
}

export type PosthogStart =
  | { start: true; key: string; host: string }
  | {
      start: false;
      reason: 'development' | 'disabled' | 'no-key' | 'bad-host' | 'gpc';
    };

/**
 * The consent seam: PostHog loads only when this returns true. Today the one
 * check is Global Privacy Control; a consent banner or opt-out would add its
 * answer here.
 */
export function posthogConsentAllows(
  nav: { globalPrivacyControl?: boolean } | undefined
): boolean {
  return nav?.globalPrivacyControl !== true;
}

/** Decides, once per page load, whether PostHog starts. */
export function resolvePosthogStart(
  env: PosthogEnv,
  context: {
    development: boolean;
    nav: { globalPrivacyControl?: boolean } | undefined;
  }
): PosthogStart {
  if (context.development) return { start: false, reason: 'development' };
  if (env.VITE_POSTHOG_ENABLED !== 'true') {
    return { start: false, reason: 'disabled' };
  }
  const key = env.VITE_POSTHOG_API_KEY?.trim();
  if (!key) return { start: false, reason: 'no-key' };
  const host = checkPosthogHost(env.VITE_POSTHOG_HOST);
  if (!host.ok) return { start: false, reason: 'bad-host' };
  if (!posthogConsentAllows(context.nav)) {
    return { start: false, reason: 'gpc' };
  }
  return { start: true, key, host: host.host };
}

/**
 * Which remote flag keys PostHog may turn on, from
 * `VITE_POSTHOG_REMOTE_FLAGS`: unset lets PostHog serve every remote flag
 * without a build value (the upstream behavior); `none` lets it serve none;
 * otherwise a comma-separated list of keys. A flag PostHog may not serve and
 * the build does not set reads as off, without waiting for PostHog.
 */
export function posthogMayServeFlag(
  allowlist: string | undefined,
  key: string
): boolean {
  if (allowlist === undefined) return true;
  const keys = allowlist
    .split(',')
    .map((entry) => entry.trim())
    .filter((entry) => entry && entry !== 'none');
  return keys.includes(key);
}
