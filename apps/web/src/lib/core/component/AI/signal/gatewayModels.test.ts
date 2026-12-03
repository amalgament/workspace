import { describe, expect, it } from 'vitest';
import {
  gatewayDefaultModel,
  gatewayModelOptions,
  modelsOf,
} from './gatewayModels';

const models = [
  {
    id: 'vercel/anthropic/claude-haiku-4.5',
    name: 'Claude Haiku 4.5',
    vendor: 'Anthropic',
  },
  { id: 'vercel/openai/gpt-5.4', name: 'GPT-5.4', vendor: 'OpenAI' },
] as const;

describe('gateway chat models', () => {
  it('keeps only well-formed gateway entries from the backend', () => {
    expect(
      modelsOf({
        models: [
          ...models,
          // Not a gateway id: never offered from this list.
          { id: 'openai/gpt-5.5', name: 'GPT-5.5', vendor: 'OpenAI' },
        ] as never,
      })
    ).toEqual(models);
    expect(modelsOf({ models: [] })).toEqual([]);
  });

  it('lists gateway models under vendor headings in backend order', () => {
    expect(gatewayModelOptions(models, true)).toEqual([
      {
        id: 'vercel/anthropic/claude-haiku-4.5',
        label: 'Claude Haiku 4.5',
        group: 'Anthropic',
        available: true,
      },
      {
        id: 'vercel/openai/gpt-5.4',
        label: 'GPT-5.4',
        group: 'OpenAI',
        available: true,
      },
    ]);
    expect(
      gatewayModelOptions(models, false).every((option) => !option.available)
    ).toBe(true);
  });

  it('starts on the standard model when offered', () => {
    expect(gatewayDefaultModel(models)).toBe(
      'vercel/anthropic/claude-haiku-4.5'
    );
    expect(gatewayDefaultModel([models[1]])).toBe('vercel/openai/gpt-5.4');
    expect(gatewayDefaultModel([])).toBeUndefined();
  });
});
