import { DEVELOPMENT_PROXY_PREFIX } from '@core/constant/developmentProxy';
import { fireAndForget } from '@core/util/fireAndForget';
import { isIgnorableError } from '@core/util/ignorableErrors';
import { recordBrowserTursoCacheNavigation } from '@graphql-cache/rollout-observability';
import { Telemetry, type TelemetryInitConfig } from '@macro-inc/observability';
import {
  createWebTracingProvider,
  StackContextManager,
} from '@macro-inc/observability/web';
import { startBootTrace } from './boot';
import { frontendInstanceId } from './frontend-instance';
import { osType } from './os-type';
import { startRuntimeResourceSampling } from './runtime-resources';
import { samplingKey, samplingRates } from './sampling';
import { startTypingBurstTelemetry } from './typing-burst';
import { initializeUiOperationTelemetry } from './ui-operation';

async function browserTelemetryEnabled(hasExporter: boolean): Promise<boolean> {
  const override = import.meta.env.VITE_ENABLE_BROWSER_OTEL;

  if (override === 'false') return false;
  if (override === 'true') return true;

  if (import.meta.hot) return hasExporter;

  if (!import.meta.env.VITE_POSTHOG_API_KEY) return false;

  const { analytics } = await import('@app/lib/analytics');
  if (!analytics.posthogStarted) return false;
  const flag = 'enable-browser-otel';
  const current = analytics.posthog.isFeatureEnabled(flag);
  if (current !== undefined) return current;

  return new Promise((resolve) => {
    let unsubscribe: (() => void) | undefined;
    let settled = false;
    const timeout = window.setTimeout(() => finish(false), 3_000);

    const finish = (enabled: boolean) => {
      settled = true;
      window.clearTimeout(timeout);
      unsubscribe?.();
      resolve(enabled);
    };

    unsubscribe = analytics.posthog.onFeatureFlags((_flags, _variants, ctx) => {
      finish(
        !ctx?.errorsLoading &&
          (analytics.posthog.isFeatureEnabled(flag) ?? false)
      );
    });

    if (settled) unsubscribe();
  });
}

/**
 * A local stack's analytics proxy forwards to the collector; the standalone
 * dev server against hosted dev reaches it through its own proxy.
 */
function localDevelopmentTracesUrl(): string {
  const standalone =
    import.meta.env.VITE_DEV_PROXY === true ||
    import.meta.env.VITE_DEV_PROXY === 'true';
  return standalone
    ? `${DEVELOPMENT_PROXY_PREFIX}/otlp/v1/traces`
    : 'http://localhost:8098/i/otlp/v1/traces';
}

/** Initialize browser telemetry and its application-level lifecycle hooks. */
export async function initializeBrowserObservability(
  onProviderReady?: () => void
): Promise<void> {
  let browserEnabled = false;
  let disposed = false;
  import.meta.hot?.dispose(() => {
    disposed = true;
  });
  const configuredTracesUrl =
    import.meta.env.VITE_OTEL_EXPORTER_URL ??
    (import.meta.hot ? localDevelopmentTracesUrl() : undefined);
  // Local stacks use a same-origin path; exporters expect an absolute URL.
  const tracesUrl = configuredTracesUrl
    ? new URL(configuredTracesUrl, window.location.origin).href
    : undefined;
  const environment =
    import.meta.env.VITE_OTEL_ENV ??
    (import.meta.env.MODE === 'production' ? 'prod' : 'dev');
  let enablement: Promise<boolean> | undefined;
  async function resolveEnablement(): Promise<boolean> {
    browserEnabled = await browserTelemetryEnabled(Boolean(tracesUrl));
    return browserEnabled;
  }
  const telemetryConfig: TelemetryInitConfig = {
    serviceName: 'web-app',
    environment,
    sampling: samplingRates(environment),
    samplingKey,
    tracesUrl,
    logsUrl: tracesUrl?.replace(/\/v1\/traces\/?$/, '/v1/logs'),
    exportFetch: (input, init) =>
      fetch(input, { ...init, credentials: 'omit' }),
    contextManager: new StackContextManager(),
    resourceAttributes: {
      'service.version': import.meta.env.__APP_VERSION__,
      frontend_instance_id: frontendInstanceId,
      'app.runtime': 'browser',
      'app.platform': 'web',
      'os.type': osType(),
    },
    spanAttributes: () => ({
      frontend_instance_id: frontendInstanceId,
    }),
    enabled: () => (enablement ??= resolveEnablement()),
  };

  const initialization = Telemetry.init({
    ...telemetryConfig,
    tracingProvider: (resource, getUserId, sampling) =>
      createWebTracingProvider(telemetryConfig, resource, getUserId, sampling),
  });
  // Capture early UI operations locally while the exporter awaits enablement.
  const disposeUiTelemetry = initializeUiOperationTelemetry();
  import.meta.hot?.dispose(disposeUiTelemetry);
  startBootTrace();
  onProviderReady?.();
  await initialization;
  if (disposed) return;
  if (browserEnabled) {
    const disposeTyping = startTypingBurstTelemetry();
    import.meta.hot?.dispose(disposeTyping);
    const disposeResources = startRuntimeResourceSampling();
    import.meta.hot?.dispose(disposeResources);
  }
  recordBrowserTursoCacheNavigation();

  window.addEventListener('pagehide', () =>
    fireAndForget(Telemetry.flush(), 'telemetry-flush')
  );
  window.addEventListener('error', (event) => {
    if (isIgnorableError({ message: event.message, source: event.filename })) {
      return;
    }
    Telemetry.error(event.error ?? event.message, {
      'error.source': 'window',
    });
  });
  window.addEventListener('unhandledrejection', (event) => {
    Telemetry.error(event.reason, {
      'error.source': 'unhandledrejection',
    });
  });
}
