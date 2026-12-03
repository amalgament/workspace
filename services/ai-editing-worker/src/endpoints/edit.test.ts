import { describe, expect, it, vi } from 'vitest';

// The sandbox loads a wasm module vitest cannot resolve; model resolution
// does not use it.
vi.mock('../sandbox', () => ({ runInSandbox: vi.fn() }));
const { buildModels } = await import('./edit');

type BuildEnv = Parameters<typeof buildModels>[0];
const env = (keys: Partial<BuildEnv>) =>
  ({
    ANTHROPIC_API_KEY: 'a',
    OPENAI_API_KEY: 'o',
    CEREBRAS_API_KEY: '',
    GOOGLE_GENERATIVE_AI_API_KEY: '',
    llmRoutes: true,
    ...keys,
  }) as BuildEnv;

const modelId = (model: unknown) => (model as { modelId: string }).modelId;

describe('buildModels with an optional provider unset', () => {
  it('skips a provider with no key and uses the next model in the chain', () => {
    const { fast } = buildModels(
      env({}),
      {
        fast: [
          { provider: 'cerebras', model: 'zai-glm-4.7' },
          { provider: 'anthropic', model: 'claude-sonnet-4-6' },
        ],
      },
      'fast'
    );
    expect(modelId(fast)).toBe('claude-sonnet-4-6');
  });

  it('keeps the provider when its key is set', () => {
    const { fast } = buildModels(
      env({ CEREBRAS_API_KEY: 'c' }),
      {
        fast: [
          { provider: 'cerebras', model: 'zai-glm-4.7' },
          { provider: 'anthropic', model: 'claude-sonnet-4-6' },
        ],
      },
      'fast'
    );
    expect(modelId(fast)).not.toBe('claude-sonnet-4-6');
  });

  it('fails loudly when no model in the chain has a key', () => {
    expect(() =>
      buildModels(
        env({}),
        { fast: [{ provider: 'cerebras', model: 'zai-glm-4.7' }] },
        'fast'
      )
    ).toThrow(/CEREBRAS_API_KEY is not set/);
  });
});

describe('buildModels with the model routes off', () => {
  it('throws before building a provider client, even with keys present', () => {
    expect(() =>
      buildModels(
        env({ llmRoutes: false }),
        { fast: [{ provider: 'anthropic', model: 'claude-sonnet-4-6' }] },
        'fast'
      )
    ).toThrow(/turned off on this server/);
  });
});
