import type * as ToastModule from '@core/component/Toast/Toast';
import { toast } from '@core/component/Toast/Toast';
import { useAiUsageLimitState } from '@core/constant/AiUsageLimitState';
import { ThrownResultError, throwOnErr } from '@core/util/result';
import { agentHarnessServiceClient } from '@service-agent-harness/client';
import { QueryClient } from '@tanstack/solid-query';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  observeAiUsageLimitMutations,
  showAiUsageLimit,
} from './ai-usage-limit-handling';

const { leaveAfterPlatformSessionEnded } = vi.hoisted(() => ({
  leaveAfterPlatformSessionEnded: vi.fn(async () => {}),
}));

vi.mock('@components/app/SessionExpiredRedirect', () => ({
  leaveAfterPlatformSessionEnded,
}));

vi.mock('@core/component/Toast/Toast', async (importOriginal) => {
  const actual = await importOriginal<typeof ToastModule>();
  return { ...actual, toast: { ...actual.toast, alert: vi.fn() } };
});

const state = useAiUsageLimitState();
const fetch = vi.fn<typeof window.fetch>();
let client: QueryClient;
let unsubscribe: () => void;

beforeEach(() => {
  state.hideUsageLimit();
  fetch.mockReset();
  leaveAfterPlatformSessionEnded.mockClear();
  vi.mocked(toast.alert).mockClear();
  vi.stubGlobal('fetch', fetch);
  client = new QueryClient({
    defaultOptions: { mutations: { retry: false, gcTime: 0 } },
  });
  unsubscribe = observeAiUsageLimitMutations(client);
});

afterEach(() => {
  unsubscribe();
  client.clear();
  state.hideUsageLimit();
  vi.unstubAllGlobals();
});

/** Runs a session prompt as a foreground action answered with `response`. */
async function promptAnswered(response: Response | Error) {
  // Every attempt gets the same answer, whatever the client's retry policy.
  if (response instanceof Error) fetch.mockRejectedValue(response);
  else fetch.mockImplementation(async () => response.clone());
  const mutation = client.getMutationCache().build(client, {
    mutationFn: () =>
      throwOnErr(() =>
        agentHarnessServiceClient.control('session', {
          type: 'prompt',
          prompt: 'Hello',
        })
      ),
  });
  await expect(mutation.execute(undefined)).rejects.toBeInstanceOf(
    ThrownResultError
  );
  await vi.dynamicImportSettled();
}

test.each([
  'ai_allowance_exhausted',
  'ai_free_allowance_exhausted',
  'ai_overage_limit_reached',
  'ai_overage_payment_failed',
])('a refusal paying lifts (%s) opens the buy dialog', (reason) => {
  showAiUsageLimit(reason);
  expect(state.usageLimitOpen()).toBe(true);
  expect(state.usageLimitCode()).toBe(reason);
});

test.each([
  'ai_session_ended',
  'ai_support_no_budget',
  'ai_platform_not_linked',
  'ai_some_reason_from_a_newer_server',
])('%s never opens the buy dialog', async (reason) => {
  showAiUsageLimit(reason);
  await vi.dynamicImportSettled();
  expect(state.usageLimitOpen()).toBe(false);
  expect(state.usageLimitCode()).toBe(null);
});

test('a refusal this client does not know says AI could not start', () => {
  showAiUsageLimit('ai_some_reason_from_a_newer_server');
  expect(toast.alert).toHaveBeenCalledWith(
    "Couldn't start AI right now. Try again."
  );
  expect(leaveAfterPlatformSessionEnded).not.toHaveBeenCalled();
});

test('a support seat whose staff sign-in expired is sent to sign in, not offered credits', async () => {
  // The platform answers 404 once the 12-hour staff sign-in has passed; the
  // harness refuses the prompt with this body.
  await promptAnswered(
    Response.json(
      {
        code: 'ai_session_ended',
        error: 'Your session ended. Sign in again to keep going.',
      },
      { status: 402 }
    )
  );
  expect(leaveAfterPlatformSessionEnded).toHaveBeenCalledOnce();
  expect(state.usageLimitOpen()).toBe(false);
});

test.each([
  [
    'a 503 outage',
    Response.json({ code: 'ai_billing_unavailable' }, { status: 503 }),
  ],
  ['a 502 from the gateway', new Response('Bad gateway', { status: 502 })],
  ['an unreachable service', new TypeError('Failed to fetch')],
])(
  '%s neither signs out nor opens the buy dialog',
  async (_name, response) => {
    await promptAnswered(response);
    expect(leaveAfterPlatformSessionEnded).not.toHaveBeenCalled();
    expect(toast.alert).not.toHaveBeenCalled();
    expect(state.usageLimitOpen()).toBe(false);
  }
);
