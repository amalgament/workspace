import type { Plugin } from 'vite';
import { checkPosthogBuildEnv } from '../src/lib/analytics/posthog-config';

/**
 * Fails a build whose PostHog key would send events to an empty host or to
 * upstream infrastructure (a Macro or macroverse host). The app refuses the
 * same at runtime; this stops such a bundle from being made at all.
 */
export function posthogHostGuard(): Plugin {
  return {
    name: 'posthog-host-guard',
    apply: 'build',
    configResolved(config) {
      const problem = checkPosthogBuildEnv({
        VITE_POSTHOG_API_KEY: config.env.VITE_POSTHOG_API_KEY,
        VITE_POSTHOG_HOST: config.env.VITE_POSTHOG_HOST,
      });
      if (problem) {
        throw new Error(`PostHog build check failed: ${problem}`);
      }
    },
  };
}
