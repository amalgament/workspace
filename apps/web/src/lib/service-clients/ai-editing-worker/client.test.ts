import { toastAiEditResult } from '@app/features/block-md/queries/ai-edit';
import { useAiUsageLimitState } from '@core/constant/AiUsageLimitState';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import {
  AI_EDITING_UNAVAILABLE,
  hasActiveAiEdit,
  requestAiEdit,
} from './client';

const { failure, flagEnabled, permissionToken, span } = vi.hoisted(() => ({
  failure: vi.fn(),
  flagEnabled: vi.fn(() => true),
  permissionToken: vi.fn(),
  span: {
    setAttr: vi.fn(),
    injectTraceHeaders: vi.fn(),
    error: vi.fn(),
    end: vi.fn(),
  },
}));

vi.mock('@core/component/Toast/Toast', () => ({ toast: { failure } }));
vi.mock('@core/constant/featureFlags', () => ({
  enableInlineAiEditing: { key: 'inline-ai-editing', override: undefined },
  isFeatureEnabled: flagEnabled,
}));
vi.mock('@service-storage/client', () => ({
  getDocumentPermissionToken: permissionToken,
}));
vi.mock('@macro-inc/observability', () => ({
  Telemetry: { span: () => span },
}));

const state = useAiUsageLimitState();
const fetch = vi.fn<typeof window.fetch>();

beforeEach(() => {
  vi.clearAllMocks();
  flagEnabled.mockReturnValue(true);
  state.hideUsageLimit();
  permissionToken.mockResolvedValue('test-document-permission');
  vi.stubGlobal('fetch', fetch);
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

afterEach(() => {
  state.hideUsageLimit();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

test.each([
  'ai_allowance_exhausted',
  'ai_free_allowance_exhausted',
  'ai_overage_limit_reached',
  'ai_overage_payment_failed',
])(
  'opens the usage dialog for a rejected edit (%s) without applying ops or showing a generic toast',
  async (code) => {
    fetch.mockResolvedValueOnce(
      Response.json({ code, error: 'Usage blocked' }, { status: 402 })
    );
    const onOps = vi.fn();

    const result = await requestAiEdit({
      documentId: 'document',
      prompt: 'Improve this',
      onOps,
    });
    expect(state.usageLimitOpen()).toBe(false);
    toastAiEditResult(result);

    expect(result).toEqual({
      kind: 'usage-limit',
      error: { code: 'AI_USAGE_LIMIT', reason: code, message: 'Usage blocked' },
    });
    expect(state.usageLimitOpen()).toBe(true);
    expect(state.usageLimitCode()).toBe(code);
    expect(failure).not.toHaveBeenCalled();
    expect(onOps).not.toHaveBeenCalled();
    expect(hasActiveAiEdit('document')).toBe(false);
    expect(span.end).toHaveBeenCalledOnce();
  }
);

test.each([403, 500, 503])(
  'keeps non-quota HTTP %i edit failures as generic errors',
  async (status) => {
    fetch.mockResolvedValueOnce(
      Response.json({ code: 'ai_billing_unavailable' }, { status })
    );

    const result = await requestAiEdit({
      documentId: 'document',
      prompt: 'Improve this',
    });
    toastAiEditResult(result);

    expect(result).toEqual({ kind: 'failed' });
    expect(state.usageLimitOpen()).toBe(false);
    expect(failure).toHaveBeenCalledWith('AI edit failed');
    expect(hasActiveAiEdit('document')).toBe(false);
  }
);

test('keeps successful edits and clarification requests distinct from quota failures', async () => {
  const onOps = vi.fn();
  fetch.mockResolvedValueOnce(Response.json({ ops: [] }));
  expect(
    await requestAiEdit({
      documentId: 'document',
      prompt: 'Improve this',
      onOps,
    })
  ).toEqual({ kind: 'ok' });
  expect(onOps).toHaveBeenCalledWith([]);

  fetch.mockResolvedValueOnce(
    Response.json({ ops: [], clarification: 'Which paragraph?' })
  );
  const result = await requestAiEdit({
    documentId: 'document',
    prompt: 'Improve this',
  });
  toastAiEditResult(result);

  expect(failure).toHaveBeenCalledWith('Which paragraph?');
  expect(state.usageLimitOpen()).toBe(false);
});

test('sends no Google model in any role, and runs the fast path on Haiku then GPT-5 mini', async () => {
  fetch.mockResolvedValueOnce(Response.json({ ops: [] }));
  await requestAiEdit({
    documentId: 'document',
    prompt: 'Improve this',
    mode: 'fast',
  });

  const init = fetch.mock.calls[0]?.[1];
  const body = JSON.parse(String(init?.body)) as {
    models: Record<string, { provider: string; model: string }[]>;
  };
  for (const chain of Object.values(body.models)) {
    for (const { provider, model } of chain) {
      expect(provider).not.toBe('google');
      expect(model).not.toContain('gemini');
    }
  }
  expect(body.models.fast).toEqual([
    { provider: 'anthropic', model: 'claude-haiku-4-5' },
    { provider: 'openai', model: 'gpt-5-mini' },
  ]);
});

test('never calls the worker when inline AI editing is off', async () => {
  flagEnabled.mockReturnValue(false);
  const onOps = vi.fn();

  const result = await requestAiEdit({
    documentId: 'document',
    prompt: 'Improve this',
    mode: 'fast',
    onOps,
  });
  toastAiEditResult(result);

  expect(result).toEqual({ kind: 'blocked', message: AI_EDITING_UNAVAILABLE });
  expect(fetch).not.toHaveBeenCalled();
  expect(permissionToken).not.toHaveBeenCalled();
  expect(onOps).not.toHaveBeenCalled();
  expect(hasActiveAiEdit('document')).toBe(false);
  expect(failure).toHaveBeenCalledWith(AI_EDITING_UNAVAILABLE);
});

test('runs the edit request under its explicitly supplied parent context', async () => {
  const { NOOP_SPAN } = await vi.importActual<
    typeof import('@macro-inc/observability')
  >('@macro-inc/observability');
  const run = vi.spyOn(NOOP_SPAN, 'run');
  const parent = NOOP_SPAN;
  fetch.mockResolvedValue(new Response('{}', { status: 200 }));
  await requestAiEdit({
    documentId: 'document',
    prompt: 'test',
    parentSpan: parent,
  });
  expect(run).toHaveBeenCalledOnce();
  expect(span.injectTraceHeaders).toHaveBeenCalledOnce();
});
