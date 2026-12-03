/**
 * What a turn the runtime errored asks of the reader. Most failures leave the
 * session usable, so the next message starts a fresh turn. A conversation
 * over the AI size limit is different: the agent compacts it on its own when
 * it can, and only reaches here when it could not, so another message would
 * fail the same way.
 */
export const TURN_FAILED_LABEL =
  'An error was encountered with your session. Send another message to continue';

export const SESSION_TOO_LONG_LABEL =
  'This chat got too long for the model. Start a new chat, or pick a model with more room.';

/**
 * The runtime's ways of saying the conversation is over the size limit,
 * prepaid refusals (`over the 95000-token limit for prepaid AI`) included.
 * These never get the general label: "send another message" contradicts
 * "start a new chat".
 */
const TOO_LONG =
  /prompt is too long|prepaid AI size limit|limit for prepaid AI|prepaid AI limit|got too long for|too large to compact|exceeds (the )?(model )?context|context (window|length) exceeded/i;

/**
 * Refusals the runtime writes for the person, before the turn runs: one
 * message too long to read, a model the agent's own key cannot run, a saved
 * model that is gone. Each already says what to do, so it is the label
 * itself rather than a detail behind the general one.
 */
const IN_THE_PERSON_S_TERMS =
  /^This message is too long\. |^This agent runs on its .+ API key\. Choose an? .+ model\.$|^This agent's model is no longer available\. /;

/**
 * Plain words for each stable failure code. The model route answers every
 * failure with an Anthropic error envelope carrying one of these codes and
 * the same words (`agent_egress::domain::model_error`); the session's turn
 * watchdog and model switch use theirs. A runtime may pass the words, the
 * code, or the whole envelope, so each is recognised. Never an amount.
 */
export const FAILURE_REASONS = {
  out_of_credit:
    "There isn't enough credit left for this request. Add credits, or pick a less expensive model.",
  rate_limited:
    'AI is busy with other requests right now. Try again in a moment.',
  timed_out: 'The model took too long to answer. Try again.',
  turn_timed_out: 'This reply took too long and was stopped. Try again.',
  turn_runaway:
    "I wasn't making progress, so I stopped. Here's what I found so far; tell me how you'd like to continue.",
  provider_down:
    'AI is temporarily unavailable. Please try again in a few minutes.',
  model_refused:
    "The selected model can't handle this request. Pick another model.",
  not_offered:
    'That model is not offered in this workspace. Pick another model.',
  model_switch_failed:
    'The chosen model could not be started for this reply. Try again.',
  delivery_uncertain:
    'This message may not have reached the agent, so it was not sent again. Check the reply, then send it again if you need to.',
} as const;

type FailureCode = keyof typeof FAILURE_REASONS;

const CODE_MARK = /"code"\s*:\s*"([a-z_]+)"/;

/** The plain reason a runtime's `message` names, by its words or its code. */
function knownReason(message: string): string | undefined {
  for (const reason of Object.values(FAILURE_REASONS)) {
    if (message.includes(reason)) return reason;
  }
  const code = CODE_MARK.exec(message)?.[1];
  if (code && code in FAILURE_REASONS) {
    return FAILURE_REASONS[code as FailureCode];
  }
  return undefined;
}

/** The label for a turn that failed with the runtime's `message`. */
export function turnFailedLabel(message: string | undefined): string {
  if (!message) return TURN_FAILED_LABEL;
  if (IN_THE_PERSON_S_TERMS.test(message)) return message;
  if (TOO_LONG.test(message) || CODE_MARK.exec(message)?.[1] === 'too_long') {
    return SESSION_TOO_LONG_LABEL;
  }
  return knownReason(message) ?? TURN_FAILED_LABEL;
}

/** The detail under a failed turn's label: the runtime's own account, unless
 * the label already is it or already says it in plain words (a raw error
 * envelope under it would only repeat the label in JSON). */
export function turnFailedDetail(message: string | undefined) {
  if (!message || turnFailedLabel(message) === message) return undefined;
  return knownReason(message) ? undefined : message;
}
