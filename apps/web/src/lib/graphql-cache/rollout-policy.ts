import type { CacheRolloutCohort } from './telemetry';

export type BooleanFlag = boolean | undefined;

export type BrowserTursoCacheRolloutInput = {
  /** Whether the browser has the worker, lock and storage APIs the cache needs. */
  browserSupported: boolean;
  disableEnvOverride: BooleanFlag;
  posthogDisable: BooleanFlag;
};

export type BrowserTursoCacheRolloutDecision = {
  enabled: boolean;
  cohort: CacheRolloutCohort;
  reason:
    | 'emergency-disabled'
    | 'browser-unsupported'
    | 'graphql-transport-enabled';
};

/**
 * Pure cache rollout policy. The cache is on unless the emergency flag kills
 * it, and any true kill source wins. A
 * browser without the cache's worker and storage APIs stays uncached.
 */
export function resolveBrowserTursoCacheRollout(
  input: BrowserTursoCacheRolloutInput
): BrowserTursoCacheRolloutDecision {
  if (input.disableEnvOverride === true || input.posthogDisable === true) {
    return {
      enabled: false,
      cohort: 'control',
      reason: 'emergency-disabled',
    };
  }
  // Outside the experiment: these browsers can only ever run uncached.
  if (!input.browserSupported) {
    return {
      enabled: false,
      cohort: 'unknown',
      reason: 'browser-unsupported',
    };
  }
  return {
    enabled: true,
    cohort: 'treatment',
    reason: 'graphql-transport-enabled',
  };
}
