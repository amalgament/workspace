/**
 * A message typed while the agent's question form is open. Left as it was,
 * the message only queued behind the open question and the chat sat stuck
 * until someone found the form. Now the typed message wins: the form is
 * declined, the turn goes on without its answer, and the message is
 * delivered after it. Only a plain question form gives way this way; a
 * user tool under review (an email, an event) or a URL consent stays until
 * it is answered on its own card.
 */

import type { InteractionIdentity } from '@app/features/agent-interactions/context/interaction';
import type { PendingInteraction } from '@service-agent-fold/generated/types';

/** The open question form a typed message skips, when there is one. */
export function questionToSkip(
  pending: readonly PendingInteraction[],
  canAnswer: boolean
): InteractionIdentity | undefined {
  if (!canAnswer) return undefined;
  const question = pending.find(
    (
      request
    ): request is Extract<PendingInteraction, { kind: 'elicitation' }> =>
      request.kind === 'elicitation' && request.request.kind === 'form'
  );
  return question
    ? {
        kind: 'elicitation',
        requestId: question.requestId,
        turn: question.turn,
      }
    : undefined;
}
