import { errorDetail } from './unwrap';
import { sdkVerbs } from './verbs';

/**
 * A generated SDK operation lifecycle. Contains no arguments, URLs or response
 * data. A gated operation is `skipped` (answered without calling the API) or
 * `refused` (rejected), with no `started` before it. One of the first
 * {@link EXPLAINED_FAILURES} failures carries the server's explanation in
 * `error`, so a program that caught the failure still shows why it failed.
 */
export type RequestActivity = {
  id: number;
  service: string;
  operation: string;
  status: 'started' | 'completed' | 'failed' | 'skipped' | 'refused';
  /** Why a `failed` operation failed, at most {@link ERROR_CHARS} characters. */
  error?: string;
};

/** How many failures in a process carry their explanation. */
export const EXPLAINED_FAILURES = 8;

/** The longest explanation a failure carries. */
export const ERROR_CHARS = 160;

let explainedFailures = 0;

/** The failure event, with its explanation while the budget lasts. */
function failure(
  event: { id: number; service: string; operation: string },
  explanation: string,
): RequestActivity {
  const text = explanation.trim();
  if (!text || explainedFailures >= EXPLAINED_FAILURES) {
    return { ...event, status: 'failed' };
  }
  explainedFailures += 1;
  const error =
    text.length > ERROR_CHARS ? `${text.slice(0, ERROR_CHARS - 1)}…` : text;
  return { ...event, status: 'failed', error };
}

/** What a gate decides for one operation; `undefined` lets it run. */
export type RequestVerdict =
  | undefined
  | { skip: { data: unknown } }
  | { refuse: string };

let nextId = 0;
let defaultObserver: ((event: RequestActivity) => void) | undefined;
let defaultGate:
  | ((operation: { service: string; operation: string }) => RequestVerdict)
  | undefined;
let sendVerbHeader = false;

/** @internal Enable per-operation verb headers in the trusted code-mode runtime. */
export function setDefaultRequestVerbHeader(enabled: boolean) {
  sendVerbHeader = enabled;
}

/** @internal Install runtime diagnostics before constructing SDK clients. */
export function setDefaultRequestObserver(
  observer: (event: RequestActivity) => void,
) {
  defaultObserver = observer;
}

/**
 * @internal Decide, before each generated API operation, whether it runs, is
 * answered with a stand-in result, or is refused. Install it before
 * constructing SDK clients.
 */
export function setDefaultRequestGate(
  gate: (operation: { service: string; operation: string }) => RequestVerdict,
) {
  defaultGate = gate;
}

/** @internal Observe generated API operations without changing arguments or results. */
export function observeSdk<T extends object>(
  sdk: T,
  service: string,
  observer?: (event: RequestActivity) => void,
): T {
  if (!observer && !defaultObserver && !defaultGate && !sendVerbHeader)
    return sdk;
  const notify = (event: RequestActivity) => {
    for (const callback of [defaultObserver, observer]) {
      try {
        // Diagnostics must never fail the operation, including an async observer.
        void Promise.resolve(callback?.(event)).catch(() => {});
      } catch {
        // A consumer's diagnostics callback cannot change an API outcome.
      }
    }
  };
  return new Proxy(sdk, {
    get(target, key, receiver) {
      const method = Reflect.get(target, key, receiver);
      if (typeof key !== 'string' || typeof method !== 'function')
        return method;
      return async (...args: unknown[]) => {
        const event = { id: ++nextId, service, operation: key };
        const verdict = defaultGate?.({ service, operation: key });
        if (verdict && 'refuse' in verdict) {
          notify({ ...event, status: 'refused' });
          throw new Error(verdict.refuse);
        }
        if (verdict && 'skip' in verdict) {
          notify({ ...event, status: 'skipped' });
          return { data: verdict.skip.data, error: undefined };
        }
        if (sendVerbHeader) {
          const verb = sdkVerbs[`${service}.${key}`];
          if (!verb)
            throw new Error(`SDK operation ${service}.${key} has no verb`);
          // A generated call made without options passes `undefined`.
          const options = (args[0] ?? {}) as Record<string, unknown>;
          const headers = new Headers(
            options.headers as HeadersInit | undefined,
          );
          headers.set('x-macro-sdk-verb', verb);
          const requestHeaders: Record<string, string> = {};
          headers.forEach((value, name) => {
            requestHeaders[name] = value;
          });
          args[0] = { ...options, headers: requestHeaders };
        }
        notify({ ...event, status: 'started' });
        try {
          const result: unknown = await Reflect.apply(method, target, args);
          const failed =
            result !== null &&
            typeof result === 'object' &&
            'error' in result &&
            result.error != null;
          notify(
            failed
              ? failure(event, errorDetail(result.error))
              : { ...event, status: 'completed' },
          );
          return result;
        } catch (error) {
          notify(failure(event, error instanceof Error ? error.message : ''));
          throw error;
        }
      };
    },
  });
}
