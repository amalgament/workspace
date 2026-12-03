import { describe, expect, it } from 'vitest';
import {
  FAILURE_REASONS,
  SESSION_TOO_LONG_LABEL,
  TURN_FAILED_LABEL,
  turnFailedDetail,
  turnFailedLabel,
} from './turn-failed-label';

describe('the label of a failed turn', () => {
  it('says the session got too long when it did', () => {
    for (const message of [
      'Model request refused: the prompt is over the prepaid AI size limit; start a new session or shorten it.',
      'prompt is too long: the conversation is over this workspace AI size limit',
      'Session too large to compact - context exceeds model limit even after stripping media',
      'Input exceeds context window of this model',
      'CompletionError: HttpError: the request is over the 95000-token limit for prepaid AI; start a new chat or shorten it',
      'this request is too large to check against the prepaid AI limit right now; try again shortly',
    ]) {
      expect(turnFailedLabel(message)).toBe(SESSION_TOO_LONG_LABEL);
      expect(turnFailedLabel(message)).not.toMatch(/send another message/i);
    }
  });

  it('shows a refusal written for the person as the label itself', () => {
    for (const message of [
      'This message is too long. Split it into smaller messages or attach it as a file.',
      'This agent runs on its Anthropic API key. Choose a Anthropic model.',
      "This agent's model is no longer available. Pick another model.",
    ]) {
      expect(turnFailedLabel(message)).toBe(message);
      expect(turnFailedDetail(message)).toBeUndefined();
    }
  });

  it('keeps the runtime account as the detail under a general label', () => {
    expect(turnFailedDetail('upstream request failed')).toBe(
      'upstream request failed'
    );
    expect(turnFailedDetail('Invalid params')).toBe('Invalid params');
    expect(turnFailedDetail(undefined)).toBeUndefined();
  });

  it('keeps the general label for any other failure', () => {
    expect(turnFailedLabel('upstream request failed')).toBe(TURN_FAILED_LABEL);
    expect(turnFailedLabel(undefined)).toBe(TURN_FAILED_LABEL);
  });

  it('maps every model-route failure to plain words', () => {
    const cases: [string, string][] = [
      // The egress's envelope for a workspace out of credit (402).
      [
        '{"type":"error","error":{"type":"billing_error","message":"There isn\'t enough credit left for this request. Add credits, or pick a less expensive model.","code":"out_of_credit"}}',
        FAILURE_REASONS.out_of_credit,
      ],
      // A provider's 429 and 500, rewritten by the egress.
      [
        'AI_APICallError: AI is busy with other requests right now. Try again in a moment.',
        FAILURE_REASONS.rate_limited,
      ],
      [
        '{"type":"error","error":{"type":"overloaded_error","message":"x","code":"provider_down"}}',
        FAILURE_REASONS.provider_down,
      ],
      // A hung stream, and a turn the watchdog stopped.
      [
        'The model took too long to answer. Try again.',
        FAILURE_REASONS.timed_out,
      ],
      [
        'This reply took too long and was stopped. Try again.',
        FAILURE_REASONS.turn_timed_out,
      ],
      [
        'The chosen model could not be started for this reply. Try again.',
        FAILURE_REASONS.model_switch_failed,
      ],
    ];
    for (const [message, label] of cases) {
      expect(turnFailedLabel(message)).toBe(label);
      expect(turnFailedLabel(message)).not.toMatch(/send another message/i);
    }
    // Too long, by its code or its words, says to start a new chat.
    expect(
      turnFailedLabel(
        '{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: over the limit","code":"too_long"}}'
      )
    ).toBe(SESSION_TOO_LONG_LABEL);
  });

  it('never shows an amount of credit', () => {
    for (const reason of Object.values(FAILURE_REASONS)) {
      expect(reason).not.toMatch(/[$\d]/);
    }
  });
});
