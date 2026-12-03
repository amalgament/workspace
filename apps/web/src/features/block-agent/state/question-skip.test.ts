import type { PendingInteraction } from '@service-agent-fold/generated/types';
import { describe, expect, it } from 'vitest';
import { questionToSkip } from './question-skip';

const form = {
  kind: 'elicitation',
  requestId: 7,
  turn: 3,
  toolCall: null,
  message: 'Which columns?',
  request: { kind: 'form' },
} as unknown as PendingInteraction;

const userTool = {
  ...form,
  requestId: 8,
  request: { kind: 'user_tool' },
} as unknown as PendingInteraction;

describe('a message typed while a question is open', () => {
  it('skips the open question form so the chat goes on', () => {
    expect(questionToSkip([form], true)).toEqual({
      kind: 'elicitation',
      requestId: 7,
      turn: 3,
    });
  });

  it('leaves reviews, and anyone who cannot answer, as they were', () => {
    expect(questionToSkip([userTool], true)).toBeUndefined();
    expect(questionToSkip([form], false)).toBeUndefined();
    expect(questionToSkip([], true)).toBeUndefined();
  });
});
