import type {
  EverythingReport,
  WorkspaceImportSource,
} from '@service-cognition/import';
import type { Accessor } from 'solid-js';
import type { AgentImportHandoff } from '../core/agent-handoff';

/** Why a one-click import did not start. */
export type ImportEverythingError =
  /** Another import from this workspace is still running. */
  { kind: 'busy' } | { kind: 'failed' };

/**
 * `started` means authorization continues in another tab; the connection
 * shows up in `createConnections` once it finishes.
 */
export type ConnectOutcome = 'connected' | 'started' | 'closed' | 'unsupported';

/** The user's connected apps; `ready` is false until the answer is known. */
type ConnectionsSource = {
  connected: Accessor<ReadonlySet<string>>;
  ready: Accessor<boolean>;
};

/**
 * Whether a connection made here stays (`keep`) or is disconnected a day
 * after its import finishes cleanly (`one_time_import`).
 */
export type ConnectPurpose = 'keep' | 'one_time_import';

export type ConnectorImportContext = {
  /** Called inside an open dialog so its queries live only that long. */
  createConnections(): ConnectionsSource;
  /**
   * Connect through the app's native MCP server when it has one, otherwise
   * Pipedream; `container` keeps Pipedream's iframe usable in a modal.
   */
  connect(
    app: { appSlug: string; name: string; mcpUrl?: string },
    container?: HTMLElement,
    purpose?: ConnectPurpose
  ): Promise<ConnectOutcome>;
  /**
   * Connect an app that signs in with a pasted API key or token. Resolves
   * `undefined` once connected, else the reason it was not, to show.
   */
  connectWithToken(
    app: { appSlug: string; name: string },
    input: { token: string; account?: string },
    purpose?: ConnectPurpose
  ): Promise<string | undefined>;
  /** Hand the import to an agent chat in a split beside the current view. */
  startAgentImport(handoff: AgentImportHandoff): Promise<void>;
  /**
   * Import everything in a connected workspace in one click, with no AI and
   * no review; resolves once the import has started.
   */
  importEverything(
    source: WorkspaceImportSource
  ): Promise<ImportEverythingError | undefined>;
  /** Where a one-click import of `source` stands, kept fresh while it runs. */
  createEverythingReport(
    source: Accessor<WorkspaceImportSource>
  ): Accessor<EverythingReport | undefined>;
  /** Stop a one-click import; what it already imported stays. */
  stopEverything(source: WorkspaceImportSource): Promise<void>;
};
