import { Telemetry } from '@macro-inc/observability';
import { beforeEach, expect, it, vi } from 'vitest';
import { initializeBrowserObservability } from './browser';
import { frontendInstanceId } from './frontend-instance';
import { initializeUiOperationTelemetry } from './ui-operation';

vi.mock('@graphql-cache/rollout-observability', () => ({
  recordBrowserTursoCacheNavigation: vi.fn(),
}));
vi.mock('@macro-inc/observability', () => ({
  Telemetry: {
    init: vi.fn(),
    info: vi.fn(),
    flush: vi.fn(),
    error: vi.fn(),
  },
}));
vi.mock('@macro-inc/observability/web', () => ({
  createWebTracingProvider: vi.fn(),
  StackContextManager: class {},
}));
vi.mock('./typing-burst', () => ({
  startTypingBurstTelemetry: vi.fn(() => vi.fn()),
}));

vi.mock('./runtime-resources', () => ({
  startRuntimeResourceSampling: vi.fn(() => vi.fn()),
}));
vi.mock('./boot', () => ({ startBootTrace: vi.fn() }));
vi.mock('./os-type', () => ({ osType: () => 'linux' }));
vi.mock('./ui-operation', () => ({
  initializeUiOperationTelemetry: vi.fn(() => vi.fn()),
}));

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubEnv('VITE_ENABLE_BROWSER_OTEL', 'false');
  vi.mocked(Telemetry.init).mockImplementation(async (config) => {
    await config.enabled();
  });
});

it('drops browser and extension noise from window errors but reports app errors', async () => {
  const addEventListener = vi.spyOn(window, 'addEventListener');
  await initializeBrowserObservability();
  const onError = addEventListener.mock.calls.find(
    ([type]) => type === 'error'
  )?.[1] as (event: ErrorEvent) => void;
  addEventListener.mockRestore();
  const appError = new Error('boom');

  onError(
    new ErrorEvent('error', {
      message: 'ResizeObserver loop completed with undelivered notifications.',
    })
  );
  onError(
    new ErrorEvent('error', {
      message: "Cannot read properties of undefined (reading 'M_ID')",
      filename:
        'chrome-extension://eppiocemhmnlbhjplcgkofciiegomcon/content.js',
    })
  );
  onError(
    new ErrorEvent('error', {
      message: 'boom',
      filename: 'https://macro.com/app/app-gifhAVYj.js',
      error: appError,
    })
  );

  expect(Telemetry.error).toHaveBeenCalledOnce();
  expect(Telemetry.error).toHaveBeenCalledWith(appError, {
    'error.source': 'window',
  });
});

it('obeys the telemetry gate and labels the browser runtime', async () => {
  await initializeBrowserObservability();
  const config = vi.mocked(Telemetry.init).mock.calls[0][0];
  expect(await config.enabled()).toBe(false);
  expect(initializeUiOperationTelemetry).toHaveBeenCalledOnce();
  expect(config.resourceAttributes).toMatchObject({
    'app.runtime': 'browser',
    'app.platform': 'web',
    'os.type': 'linux',
    frontend_instance_id: frontendInstanceId,
  });
});

it('registers the provider before waiting for a single enablement decision', async () => {
  const decide = Promise.withResolvers<void>();
  const reached = Promise.withResolvers<void>();
  const onProviderReady = vi.fn();
  vi.mocked(Telemetry.init).mockImplementation(async (config) => {
    // Every consumer must get the same decision, including the exporter.
    expect(config.enabled()).toBe(config.enabled());
    reached.resolve();
    await decide.promise;
  });
  const initializing = initializeBrowserObservability(onProviderReady);
  await reached.promise;
  expect(onProviderReady).toHaveBeenCalledOnce();
  expect(initializeUiOperationTelemetry).toHaveBeenCalledOnce();
  decide.resolve();
  await initializing;
});
