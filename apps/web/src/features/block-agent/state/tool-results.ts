/**
 * Which workspace tool results have just landed in a session.
 *
 * The chat block runs a tool's response handler as its result streams in
 * (`@core/component/AI/signal/tool`): the handler refreshes what the tool
 * changed, so an open app shows the version the AI just saved and a new one
 * joins its lists. The agent block reads a folded transcript instead of a
 * stream, so it finds the same moment here: a call that was running, or was
 * not there at all, and is now complete.
 */

import type {
  FoldedMessage,
  MessagePart,
} from '@service-agent-fold/generated/types';

/** A workspace tool call that finished, as its response handler takes it. */
export type LandedToolResult = {
  id: string;
  name: string;
  output: unknown;
};

/** Each call the tracker has seen, and whether it had finished. */
export type SeenToolCalls = Map<string, boolean>;

type ToolUsePart = Extract<MessagePart, { kind: 'tool_use' }>;

/** A workspace tool's own name and result; nothing for any other tool. */
function workspaceTool(
  part: ToolUsePart
): { name: string; output: unknown } | undefined {
  if (part.detail.kind === 'macro') {
    const name = part.name.kind === 'mcp' ? part.name.tool : part.name.name;
    return { name, output: part.detail.output };
  }
  // An external server's tool never selects workspace behavior by name alone.
  if (
    part.detail.kind === 'other' &&
    part.name.kind === 'mcp' &&
    part.name.server === 'macro'
  ) {
    return {
      name: part.name.tool,
      output: part.detail.result ?? part.detail.output,
    };
  }
  return undefined;
}

/**
 * The workspace tool results in `message` that landed since the last look,
 * recording every call in `seen`.
 *
 * A result lands when its call finishes after being seen unfinished, or is
 * first seen already finished while its turn is `live` (a fast call can
 * start and finish between two looks). A finished call first seen in a
 * settled turn is history, such as a transcript opened later, and lands
 * nothing.
 */
export function landedToolResults(
  message: FoldedMessage | undefined,
  live: boolean,
  seen: SeenToolCalls
): LandedToolResult[] {
  if (!message) return [];
  const landed: LandedToolResult[] = [];
  for (const part of message.parts) {
    if (part.kind !== 'tool_use') continue;
    const tool = workspaceTool(part);
    if (!tool) continue;
    const finished =
      part.status === 'completed' &&
      tool.output !== null &&
      tool.output !== undefined;
    const before = seen.get(part.id);
    seen.set(part.id, finished);
    if (!finished || before === true) continue;
    if (before === false || live) landed.push({ id: part.id, ...tool });
  }
  return landed;
}
