import { beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  isFeatureEnabled: vi.fn<(flag: string) => boolean | undefined>(),
  unsupportedBrowserReason: vi.fn<() => string | undefined>(),
}));

vi.mock('./host/browser-support', () => ({
  unsupportedBrowserReason: mocks.unsupportedBrowserReason,
}));
vi.mock('@core/constant/featureFlags', () => ({
  disableBrowserTursoCache: {
    key: 'disable-browser-turso-cache',
    override: undefined,
  },
}));
vi.mock('@app/lib/analytics', () => ({
  analytics: {
    posthog: {
      isFeatureEnabled: mocks.isFeatureEnabled,
    },
  },
}));

import { getBrowserTursoCacheRolloutDecision } from './rollout';

describe('browser Turso cache production gate', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.isFeatureEnabled.mockReturnValue(undefined);
    mocks.unsupportedBrowserReason.mockReturnValue(undefined);
  });

  it('enables browser cache by default', () => {
    expect(getBrowserTursoCacheRolloutDecision()).toMatchObject({
      enabled: true,
      cohort: 'treatment',
      reason: 'graphql-transport-enabled',
    });
  });

  it('keeps browsers without the cache APIs uncached', () => {
    mocks.unsupportedBrowserReason.mockReturnValue(
      'OPFS is not supported by this browser'
    );
    expect(getBrowserTursoCacheRolloutDecision()).toMatchObject({
      enabled: false,
      reason: 'browser-unsupported',
    });
  });

  it('lets the independent emergency kill win', () => {
    mocks.isFeatureEnabled.mockReturnValue(true);
    expect(getBrowserTursoCacheRolloutDecision()).toMatchObject({
      enabled: false,
      reason: 'emergency-disabled',
    });
  });

  it('imports without constructing browser workers', async () => {
    const WorkerConstructor = vi.fn(() => {
      throw new Error('worker must stay lazy');
    });
    vi.stubGlobal('Worker', WorkerConstructor);
    vi.stubGlobal('SharedWorker', WorkerConstructor);

    await import('./worker/coordinator-page-adapter');

    expect(WorkerConstructor).not.toHaveBeenCalled();
    vi.unstubAllGlobals();
  });
});
