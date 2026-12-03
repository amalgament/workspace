import {
  hasToolRenderer,
  triggerToolCall,
} from '@core/component/AI/component/tool/handler';
import { fireAndForget } from '@core/util/fireAndForget';
import type { FoldedMessage } from '@service-agent-fold/generated/types';
import { type Accessor, createEffect } from 'solid-js';
import { lastTurnMessage } from '../state/control-message';
import { landedToolResults, type SeenToolCalls } from '../state/tool-results';

/**
 * Run each workspace tool's response handler once, as its result lands in
 * the session: the same refresh the chat block does from its stream, so what
 * a tool created or changed shows without a reload.
 */
export function createToolResultEffects(options: {
  sessionId: Accessor<string | undefined>;
  messages: Accessor<FoldedMessage[]>;
  /** The agent message of the running turn, when one runs. */
  liveTurn: Accessor<FoldedMessage | undefined>;
}) {
  const seen: SeenToolCalls = new Map();
  let trackedSession: string | undefined;
  createEffect(() => {
    const sessionId = options.sessionId();
    if (sessionId !== trackedSession) {
      seen.clear();
      trackedSession = sessionId;
    }
    if (!sessionId) return;
    const live = options.liveTurn();
    // The turn can close in the same update that completes its last call.
    const message = live ?? lastTurnMessage(options.messages());
    if (message?.author.kind !== 'agent') return;
    for (const result of landedToolResults(message, live !== undefined, seen)) {
      if (!hasToolRenderer(result.name)) continue;
      fireAndForget(
        triggerToolCall({
          tool_id: result.id,
          name: result.name,
          json: result.output,
          chat_id: sessionId,
          message_id: `${message.agentSessionId}:${message.turn}`,
          part_index: -1,
          type: 'response',
        }),
        'agent-tool-result'
      );
    }
  });
}
