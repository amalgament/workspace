import { analytics } from '@app/lib/analytics';
import { disableBrowserTursoCache } from '@core/constant/featureFlags';
import { unsupportedBrowserReason } from './host/browser-support';
import {
  type BrowserTursoCacheRolloutDecision,
  resolveBrowserTursoCacheRollout,
} from './rollout-policy';

/** Resolves the current gate without constructing a browser cache resource. */
export function getBrowserTursoCacheRolloutDecision(): BrowserTursoCacheRolloutDecision {
  return resolveBrowserTursoCacheRollout({
    browserSupported: unsupportedBrowserReason() === undefined,
    disableEnvOverride: disableBrowserTursoCache.override,
    // A build value (or a build that keeps this flag from PostHog) decides
    // alone, as for every other flag.
    posthogDisable:
      disableBrowserTursoCache.override === undefined
        ? analytics.posthog.isFeatureEnabled(disableBrowserTursoCache.key)
        : undefined,
  });
}
