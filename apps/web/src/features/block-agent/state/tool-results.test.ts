import type {
  FoldedMessage,
  MessagePart,
} from '@service-agent-fold/generated/types';
import { describe, expect, it } from 'vitest';
import { landedToolResults, type SeenToolCalls } from './tool-results';

type ToolUsePart = Extract<MessagePart, { kind: 'tool_use' }>;

function editApp(
  status: ToolUsePart['status'],
  output: unknown = null
): ToolUsePart {
  return {
    kind: 'tool_use',
    id: 'call-1',
    name: { kind: 'mcp', server: 'macro', tool: 'EditApp' },
    status,
    detail: {
      kind: 'macro',
      input: { appId: 'app-1', baseVersion: 1, note: 'Green button' },
      output,
      error: null,
    },
  };
}

function turn(...parts: MessagePart[]): FoldedMessage {
  return { parts } as FoldedMessage;
}

const saved = { appId: 'app-1', version: 2 };

describe('landedToolResults', () => {
  it('lands a result once, when a call seen running completes', () => {
    const seen: SeenToolCalls = new Map();
    expect(landedToolResults(turn(editApp('running')), true, seen)).toEqual([]);
    expect(
      landedToolResults(turn(editApp('completed', saved)), true, seen)
    ).toEqual([{ id: 'call-1', name: 'EditApp', output: saved }]);
    expect(
      landedToolResults(turn(editApp('completed', saved)), true, seen)
    ).toEqual([]);
  });

  it('lands a call first seen complete in the live turn', () => {
    expect(
      landedToolResults(turn(editApp('completed', saved)), true, new Map())
    ).toEqual([{ id: 'call-1', name: 'EditApp', output: saved }]);
  });

  it('lands a call that completes in the update that closes its turn', () => {
    const seen: SeenToolCalls = new Map();
    landedToolResults(turn(editApp('running')), true, seen);
    expect(
      landedToolResults(turn(editApp('completed', saved)), false, seen)
    ).toEqual([{ id: 'call-1', name: 'EditApp', output: saved }]);
  });

  it('lands nothing for history, a failed call, or a call without a result', () => {
    expect(
      landedToolResults(turn(editApp('completed', saved)), false, new Map())
    ).toEqual([]);
    const seen: SeenToolCalls = new Map();
    landedToolResults(turn(editApp('running')), true, seen);
    expect(landedToolResults(turn(editApp('failed')), true, seen)).toEqual([]);
    expect(landedToolResults(turn(editApp('completed')), true, seen)).toEqual(
      []
    );
  });

  it('reads a workspace tool the fold left generic, and no other server', () => {
    const generic = (server: string): ToolUsePart => ({
      kind: 'tool_use',
      id: `call-${server}`,
      name: { kind: 'mcp', server, tool: 'EditApp' },
      status: 'completed',
      detail: {
        kind: 'other',
        acpKind: 'other',
        output: null,
        input: {},
        result: saved,
        error: null,
      },
    });
    expect(
      landedToolResults(
        turn(generic('macro'), generic('external')),
        true,
        new Map()
      )
    ).toEqual([{ id: 'call-macro', name: 'EditApp', output: saved }]);
  });
});
