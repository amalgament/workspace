import { toast } from '@core/component/Toast/Toast';
import { queryReadyGate } from '@queries/gate';
import {
  connectPipedreamApp,
  useDeletePipedreamConnectionMutation,
  usePipedreamCatalogQuery,
  usePipedreamConnectionsQuery,
  useUpdatePipedreamConnectionMutation,
} from '@queries/pipedream-connectors';
import { createSignal } from 'solid-js';
import {
  GRANOLA_APP_SLUG,
  GRANOLA_DISPLAY_NAME,
  GRANOLA_MCP_APP_SLUG,
  type GranolaConnectionStatus,
  type GranolaKind,
  granolaConnectionStatus,
  granolaKind,
  granolaSlug,
} from '../core/granola';

/**
 * The user's Granola connection. Which Granola connects depends on the
 * deployment's connections provider, so it is read from the catalog: on
 * Pipedream, Granola's API, and connecting is the whole setup for meeting
 * import; on Composio, Granola's MCP server, which the AI can use but which
 * imports nothing (`kind` says which). `status` is undefined until both
 * lists have loaded, so callers never mistake "loading" for "not
 * connected", and `unavailable` when the deployment cannot connect Granola.
 */
export function createGranolaConnection() {
  const connections = usePipedreamConnectionsQuery({ neverSuspend: true });
  const catalog = usePipedreamCatalogQuery(() => GRANOLA_DISPLAY_NAME);
  const update = useUpdatePipedreamConnectionMutation();
  const remove = useDeletePipedreamConnectionMutation();
  const [connecting, setConnecting] = createSignal(false);

  const connectionsReady = () =>
    !connections.isPlaceholderData && queryReadyGate(connections);
  const catalogSettled = () =>
    catalog.isError || (catalog.isSuccess && !catalog.isPlaceholderData);

  /** The Granola an existing connection is, else the one the catalog offers. */
  const kind = (): GranolaKind | undefined => {
    const rows = connections.data ?? [];
    if (rows.some((row) => row.app_slug === GRANOLA_APP_SLUG)) return 'import';
    if (rows.some((row) => row.app_slug === GRANOLA_MCP_APP_SLUG)) return 'ai';
    if (!catalogSettled() || catalog.isError) return undefined;
    return granolaKind(
      (catalog.data?.pages ?? []).flatMap((page) => page.servers)
    );
  };

  const status = (): GranolaConnectionStatus | undefined => {
    if (!connectionsReady()) return undefined;
    const current = kind();
    if (current)
      return granolaConnectionStatus(
        connections.data ?? [],
        granolaSlug(current)
      );
    return catalogSettled() ? 'unavailable' : undefined;
  };

  const slug = () => granolaSlug(kind() ?? 'import');

  const connect = async () => {
    if (connecting()) return;
    setConnecting(true);
    try {
      if (status() === 'disabled') {
        await update.mutateAsync({
          app_slug: slug(),
          enabled: true,
        });
        return;
      }
      const outcome = await connectPipedreamApp({
        appSlug: slug(),
        serverName: GRANOLA_DISPLAY_NAME,
      });
      if (outcome === 'unsupported')
        toast.failure('Connectors are not available on this deployment');
    } catch {
      toast.failure('Failed to connect Granola');
    } finally {
      setConnecting(false);
    }
  };

  const disconnect = async () => {
    try {
      await remove.mutateAsync({ app_slug: slug() });
    } catch {
      toast.failure('Failed to disconnect Granola');
    }
  };

  return {
    status,
    kind,
    connect,
    connecting,
    disconnect,
    disconnecting: () => remove.isPending,
  };
}
