import type {
  EverythingReport,
  WorkspaceImportSource,
} from '@service-cognition/import';
import { createSignal } from 'solid-js';
import { vi } from 'vitest';
import type {
  ConnectOutcome,
  ConnectorImportContext,
  ImportEverythingError,
} from '../context/contracts';
import type { AgentImportHandoff } from '../core/agent-handoff';

/** An in-memory context whose connections tests drive directly. */
export function fakeConnectorImport(options?: { connected?: string[] }) {
  const [connected, setConnected] = createSignal<ReadonlySet<string>>(
    new Set(options?.connected)
  );
  let connectOutcome: ConnectOutcome = 'connected';
  const [everything, setEverything] = createSignal<EverythingReport>();
  let everythingError: ImportEverythingError | undefined;
  let tokenRefusal: string | undefined;
  const context = {
    createConnections: () => ({ connected, ready: () => true }),
    connect: vi.fn(async (app: { appSlug: string }) => {
      if (connectOutcome === 'connected')
        setConnected((previous) => new Set([...previous, app.appSlug]));
      return connectOutcome;
    }),
    connectWithToken: vi.fn(
      async (
        app: { appSlug: string },
        _input: { token: string; account?: string }
      ): Promise<string | undefined> => {
        if (tokenRefusal) return tokenRefusal;
        setConnected((previous) => new Set([...previous, app.appSlug]));
        return undefined;
      }
    ),
    startAgentImport: vi.fn(async (_handoff: AgentImportHandoff) => {}),
    importEverything: vi.fn(
      async (_source: WorkspaceImportSource) => everythingError
    ),
    createEverythingReport: () => everything,
    stopEverything: vi.fn(async (_source: WorkspaceImportSource) => {}),
  } satisfies ConnectorImportContext;
  return {
    context,
    setConnected,
    setConnectOutcome(outcome: ConnectOutcome) {
      connectOutcome = outcome;
    },
    /** What the one-click import's report says now. */
    setEverything,
    setEverythingError(error: ImportEverythingError | undefined) {
      everythingError = error;
    },
    /** Why the next token connection is refused; `undefined` accepts it. */
    setTokenRefusal(reason: string | undefined) {
      tokenRefusal = reason;
    },
  };
}
