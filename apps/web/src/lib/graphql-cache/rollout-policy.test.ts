import { describe, expect, it } from 'vitest';
import {
  type BooleanFlag,
  resolveBrowserTursoCacheRollout,
} from './rollout-policy';

const values: BooleanFlag[] = [undefined, false, true];

describe('browser Turso cache rollout policy', () => {
  it('enables the browser cache unless an emergency kill is active', () => {
    for (const disableEnvOverride of values) {
      for (const posthogDisable of values) {
        const decision = resolveBrowserTursoCacheRollout({
          browserSupported: true,
          disableEnvOverride,
          posthogDisable,
        });
        const killed = disableEnvOverride === true || posthogDisable === true;
        expect(
          decision.enabled,
          JSON.stringify({ disableEnvOverride, posthogDisable })
        ).toBe(!killed);
        expect(decision.reason).toBe(
          killed ? 'emergency-disabled' : 'graphql-transport-enabled'
        );
      }
    }
  });

  it('enables browser cache without an emergency kill', () => {
    expect(
      resolveBrowserTursoCacheRollout({
        browserSupported: true,
        disableEnvOverride: undefined,
        posthogDisable: undefined,
      })
    ).toEqual({
      enabled: true,
      cohort: 'treatment',
      reason: 'graphql-transport-enabled',
    });
  });

  it('keeps browsers without the cache APIs uncached', () => {
    expect(
      resolveBrowserTursoCacheRollout({
        browserSupported: false,
        disableEnvOverride: undefined,
        posthogDisable: undefined,
      })
    ).toEqual({
      enabled: false,
      cohort: 'unknown',
      reason: 'browser-unsupported',
    });
  });
});
