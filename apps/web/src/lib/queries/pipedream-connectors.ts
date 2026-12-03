import { linkGithubAccount } from '@core/auth/authorize-github';
import { isFeatureEnabled, macroConnect } from '@core/constant/featureFlags';
import {
  openPipedreamConnectUI,
  type PipedreamConnectEvent,
  type PipedreamConnectUI,
} from '@core/pipedream/connect-ui';
import { assignOauthUrl, reserveOauthPopup } from '@core/pipedream/oauth-popup';
import { pipedreamSlugsMatch } from '@core/pipedream/slugs';
import { ThrownResultError, throwOnErr } from '@core/util/result';
import { type Span, Telemetry } from '@macro-inc/observability';
import { authKeys } from '@queries/auth/keys';
import type { UserInfoData } from '@queries/auth/user-info';
import { queryClient } from '@queries/client';
import { queryReadyGate } from '@queries/gate';
import {
  mcpServersQueryOptions,
  useMcpServersQuery,
} from '@queries/mcp-servers';
import {
  type ConnectionPurpose,
  cognitionApiServiceClient,
  PIPEDREAM_DISABLED,
  type PipedreamCatalogResponse,
  type PipedreamConnectionResponse,
  type PipedreamOverlayResponse,
  type PipedreamTokenResponse,
  type PipedreamUpdateRequest,
  TOKEN_REFUSED,
} from '@service-cognition/client';
import type { ServerResponse } from '@service-cognition/generated/schemas';
import {
  type InfiniteData,
  infiniteQueryOptions,
  queryOptions,
  useInfiniteQuery,
  useMutation,
  useQuery,
} from '@tanstack/solid-query';
import { ResultAsync } from 'neverthrow';
import { type Accessor, createMemo } from 'solid-js';

const KEYS = {
  all: ['pipedreamConnectors'] as const,
  list: ['pipedreamConnectors', 'list'] as const,
  overlays: ['pipedreamConnectors', 'overlays'] as const,
  disconnectedAfterImport: [
    'pipedreamConnectors',
    'disconnectedAfterImport',
  ] as const,
  catalog: (search: string) =>
    ['pipedreamConnectors', 'catalog', search] as const,
  catalogIcons: ['pipedreamConnectors', 'catalogIcons'] as const,
};

/** Stable placeholder for `neverSuspend` consumers (see below). */
const NO_CONNECTIONS: PipedreamConnectionResponse[] = [];
const NO_OVERLAYS: PipedreamOverlayResponse[] = [];
const NO_SERVERS: ServerResponse[] = [];

function fetchPipedreamConnections() {
  return throwOnErr(
    async () => await cognitionApiServiceClient.listPipedreamConnections()
  );
}

function fetchDisconnectedAfterImport() {
  return throwOnErr(
    async () => await cognitionApiServiceClient.listDisconnectedAfterImport()
  );
}

const disconnectedAfterImportQueryOptions = () => ({
  queryKey: KEYS.disconnectedAfterImport,
  queryFn: fetchDisconnectedAfterImport,
});

/** Apps the person connected once to import, disconnected after it. */
export function useDisconnectedAfterImportQuery() {
  return useQuery(disconnectedAfterImportQueryOptions);
}

export function pipedreamConnectionsQueryOptions() {
  return { queryKey: KEYS.list, queryFn: fetchPipedreamConnections };
}

export function usePipedreamConnectionsQuery(options?: {
  /**
   * Poll for connection changes. Connecting finishes in the Connect UI
   * iframe, but other tabs never get a focus refetch — surfaces that must
   * flip promptly (the setup connector cards) pass a short interval.
   */
  refetchInterval?: number;
  /** See the same option on `useMcpServersQuery`. */
  neverSuspend?: boolean;
  /** See the same option on `useMcpServersQuery`. */
  enabled?: () => boolean;
}) {
  return useQuery(() => ({
    ...pipedreamConnectionsQueryOptions(),
    enabled: options?.enabled?.() ?? true,
    refetchOnMount: 'always' as const,
    refetchOnWindowFocus: 'always' as const,
    refetchInterval: options?.refetchInterval,
    placeholderData: options?.neverSuspend ? NO_CONNECTIONS : undefined,
  }));
}

function fetchPipedreamOverlays() {
  return throwOnErr(
    async () => await cognitionApiServiceClient.listPipedreamOverlays()
  );
}

function pipedreamOverlaysQueryOptions() {
  return {
    queryKey: KEYS.overlays,
    queryFn: fetchPipedreamOverlays,
    staleTime: 10 * 60 * 1000,
  };
}

/**
 * The catalog apps that connect through their own MCP server instead of
 * Pipedream. Never suspends: the empty placeholder only means "not loaded
 * yet", so surfaces that decide anything from it also check `ready`.
 */
export function usePipedreamOverlaysQuery() {
  return useQuery(() => ({
    ...pipedreamOverlaysQueryOptions(),
    placeholderData: NO_OVERLAYS,
  }));
}

function sameEndpoint(a: string, b: string) {
  return a.replace(/\/+$/, '') === b.replace(/\/+$/, '');
}

/** The catalog app a native MCP server stands in for, when it is overlaid. */
export function overlaidAppSlug(
  overlays: readonly PipedreamOverlayResponse[],
  serverUrl: string
): string | undefined {
  return overlays.find((overlay) => sameEndpoint(serverUrl, overlay.server_url))
    ?.app_slug;
}

/**
 * The overlaid apps `servers` holds an enabled, authorized native connection
 * for, by app slug.
 */
export function overlaidSlugsConnected(
  overlays: readonly PipedreamOverlayResponse[],
  servers: readonly ServerResponse[]
): string[] {
  return overlays
    .filter((overlay) =>
      servers.some(
        (server) =>
          server.enabled &&
          server.authenticated &&
          sameEndpoint(server.url, overlay.server_url)
      )
    )
    .map((overlay) => overlay.app_slug);
}

/**
 * The app slugs the current user has connected, as a set, plus whether the
 * answer is known yet. `ready` is false while a query is still serving its
 * `neverSuspend` placeholder, which callers must not read as "connected to
 * nothing". Shared by every surface that shows a connected/not-connected
 * indicator so they cannot disagree. Overlaid apps count as connected
 * through their native MCP server, never through Pipedream.
 */
export function usePipedreamConnectedSlugs(options?: {
  refetchInterval?: number;
}): {
  slugs: Accessor<ReadonlySet<string>>;
  ready: Accessor<boolean>;
} {
  const query = usePipedreamConnectionsQuery({
    neverSuspend: true,
    refetchInterval: options?.refetchInterval,
  });
  const overlays = usePipedreamOverlaysQuery();
  const servers = useMcpServersQuery({
    neverSuspend: true,
    refetchInterval: options?.refetchInterval,
  });
  const slugs = createMemo<ReadonlySet<string>>(() => {
    const overlayList = queryReadyGate(overlays) ? overlays.data : NO_OVERLAYS;
    const overlaid = new Set(overlayList.map((overlay) => overlay.app_slug));
    return new Set([
      ...(queryReadyGate(query) ? query.data : NO_CONNECTIONS)
        .filter(
          (connection) =>
            connection.enabled && !overlaid.has(connection.app_slug)
        )
        .map((connection) => connection.app_slug),
      ...overlaidSlugsConnected(
        overlayList,
        queryReadyGate(servers) ? servers.data : NO_SERVERS
      ),
    ]);
  });
  const ready = () =>
    [query, overlays, servers].every(
      (source) => !source.isPlaceholderData && queryReadyGate(source)
    );
  return { slugs, ready };
}

// Serve the previous search's results (or nothing) instead of suspending:
// first load must not block the settings page on the directory, and
// keystrokes must not blank the list while refetching.
function catalogPlaceholder(
  previous:
    | InfiniteData<PipedreamCatalogResponse, string | undefined>
    | undefined
) {
  return previous ?? { pages: [], pageParams: [] };
}

// Cached callbacks only close over the trimmed search string.
function pipedreamCatalogQueryOptions(search: string) {
  return infiniteQueryOptions({
    queryKey: KEYS.catalog(search),
    queryFn: async ({ pageParam }: { pageParam: string | undefined }) =>
      throwOnErr(
        async () =>
          await cognitionApiServiceClient.browsePipedreamCatalog({
            search: search || undefined,
            cursor: pageParam,
          })
      ),
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (lastPage: PipedreamCatalogResponse) =>
      lastPage.next_cursor ?? undefined,
    staleTime: 5 * 60 * 1000,
    placeholderData: catalogPlaceholder,
  });
}

/**
 * Browse or search the Pipedream app catalog, paged by cursor. Entries come
 * from Pipedream's app directory, ranked most-popular-first.
 */
export function usePipedreamCatalogQuery(search: () => string) {
  return useInfiniteQuery(() => pipedreamCatalogQueryOptions(search().trim()));
}

function pipedreamCatalogIconsQueryOptions() {
  return queryOptions({
    queryKey: KEYS.catalogIcons,
    queryFn: async () =>
      throwOnErr(
        async () =>
          await cognitionApiServiceClient.browsePipedreamCatalog({ limit: 50 })
      ),
    select: (page: PipedreamCatalogResponse) =>
      new Map(page.servers.map((entry) => [entry.app_slug, entry.icon_url])),
    staleTime: 5 * 60 * 1000,
  });
}

/**
 * App logos by slug, from one full-size catalog page. Connection records carry
 * only a slug. That covers all of Macro Connect's catalog, and Pipedream's most
 * popular apps; a connector outside it keeps its fallback icon.
 */
export function usePipedreamCatalogIconsQuery() {
  return useQuery(pipedreamCatalogIconsQueryOptions);
}

async function invalidateConnections() {
  // A reconnect also ends an app's "Disconnected after import" state.
  await Promise.all([
    queryClient.invalidateQueries({ queryKey: KEYS.list }),
    queryClient.invalidateQueries({ queryKey: KEYS.disconnectedAfterImport }),
  ]);
}

function upsertConnection(connection: PipedreamConnectionResponse) {
  queryClient.setQueryData(
    KEYS.list,
    (current: PipedreamConnectionResponse[] | undefined) => {
      if (!current) return [connection];
      const index = current.findIndex(
        (c) => c.app_slug === connection.app_slug
      );
      if (index === -1) return [...current, connection];
      const next = [...current];
      next[index] = connection;
      return next;
    }
  );
}

function removeConnection(appSlug: string) {
  queryClient.setQueryData(
    KEYS.list,
    (current: PipedreamConnectionResponse[] | undefined) =>
      current?.filter((c) => c.app_slug !== appSlug) ?? current
  );
}

export function useUpdatePipedreamConnectionMutation() {
  return useMutation(() => ({
    mutationFn: async (request: PipedreamUpdateRequest) =>
      throwOnErr(
        async () =>
          await cognitionApiServiceClient.updatePipedreamConnection(request)
      ),
    onSuccess: async (connection: PipedreamConnectionResponse) => {
      upsertConnection(connection);
      await invalidateConnections();
    },
  }));
}

export function useDeletePipedreamConnectionMutation() {
  return useMutation(() => ({
    mutationFn: async (args: { app_slug: string }) =>
      throwOnErr(
        async () =>
          await cognitionApiServiceClient.deletePipedreamConnection(args)
      ),
    onSuccess: async (_result: unknown, variables: { app_slug: string }) => {
      removeConnection(variables.app_slug);
      await invalidateConnections();
    },
  }));
}

/**
 * Connect an app with an API key or token the person pasted. Resolves
 * `undefined` once connected (connections cache refreshed), or the reason
 * it was not, in words to show them. The token is sent once and kept by
 * nothing here.
 */
export async function connectPipedreamAppWithToken(args: {
  appSlug: string;
  serverName: string;
  token: string;
  providerAccount?: string;
  /** See `connectPipedreamApp`. */
  purpose?: ConnectionPurpose;
}): Promise<string | undefined> {
  const result = await cognitionApiServiceClient.tokenConnectPipedreamApp({
    app_slug: args.appSlug,
    server_name: args.serverName,
    token: args.token,
    provider_account: args.providerAccount,
    purpose: args.purpose,
  });
  if (result.isErr()) {
    const refused = result.error.find((error) => error.code === TOKEN_REFUSED);
    if (!refused) return `Couldn't connect ${args.serverName}. Try again.`;
    const reason = refused.message;
    return `${reason.charAt(0).toUpperCase()}${reason.slice(1)}.`;
  }
  upsertConnection(result.value);
  await invalidateConnections();
  return undefined;
}

export type PipedreamConnectOutcome = 'connected' | 'closed' | 'unsupported';

// Whether the backend has Pipedream configured, learned from the first token
// attempt (501 → unsupported). Cached so later connect clicks on an
// unconfigured deployment fail fast instead of re-probing.
let pipedreamUnsupported = false;

// Whether this deployment connects by redirecting to the provider's consent
// page, learned from the first start. Later clicks reserve the consent tab
// inside the click, where popup blockers allow it.
let connectsByRedirect = false;

/**
 * Connect an MCP app through Pipedream's hosted Connect UI.
 *
 * Mints a Connect token (Pipedream owns the consent flow, credential
 * storage, and refresh), opens the hosted Connect UI in a fullscreen
 * iframe, and — once the user authorizes — registers the resulting account
 * with our backend, which verifies ownership against Pipedream before
 * storing it.
 *
 * An overlaid app (see {@link usePipedreamOverlaysQuery}) never goes through
 * Pipedream: it authorizes its own MCP server with the native MCP OAuth flow
 * in a new tab instead, and is connected once that server is authorized.
 * GitHub's server is authorized by the Macro GitHub account link, so GitHub
 * links the account instead.
 *
 * With the `macro-connect` flag, the backend may route the app through Macro
 * Connect instead of Pipedream: consent then runs on Connect's page in a
 * popup, and the connection is recorded once Connect confirms it.
 *
 * Resolves `'connected'` on success (connections cache already refreshed),
 * `'closed'` when the user dismissed the UI without finishing, and
 * `'unsupported'` when the deployment has no Pipedream configured. Rejects
 * on errors.
 */
export async function connectPipedreamApp(args: {
  /** The Pipedream app to connect, by name slug (e.g. `linear`). */
  appSlug: string;
  /** Display name stored on the connection row. */
  serverName?: string;
  /** Where the Connect iframe mounts; see `openPipedreamConnectUI`. */
  container?: HTMLElement;
  /**
   * The connect page's intent, when an agent's link started this: the
   * purpose the person confirmed there is recorded with the connection.
   */
  intent?: string;
  /**
   * The purpose the person chose in the connect dialog (connecting once to
   * import). The server records it only for a person in their own session.
   */
  purpose?: ConnectionPurpose;
}): Promise<PipedreamConnectOutcome> {
  // The authorization URL arrives after an await, so an overlaid app's tab
  // is reserved now, inside the click. Surfaces that offer connecting load
  // the overlays first; an uncached list falls back to opening the URL.
  const cachedOverlay = queryClient
    .getQueryData<PipedreamOverlayResponse[]>(KEYS.overlays)
    ?.find((overlay) => overlay.app_slug === args.appSlug);
  // A redirect or Macro Connect consent page also needs its tab reserved now;
  // it is closed again if the backend answers with a Pipedream token.
  const popup =
    (cachedOverlay && !linksGithub(cachedOverlay)) ||
    (!cachedOverlay && (connectsByRedirect || isFeatureEnabled(macroConnect)))
      ? reserveOauthPopup()
      : null;
  return Telemetry.span('pipedream.connect', async (span) => {
    span.setAttr('connector.app_slug', args.appSlug);
    try {
      const overlay =
        cachedOverlay ?? (await lookUpOverlay(args.appSlug, span));
      span.setAttr('connector.overlaid', overlay !== undefined);
      const outcome = !overlay
        ? await connectPipedreamAccount(args, popup, span)
        : linksGithub(overlay)
          ? await connectGithubLink(span)
          : await connectOverlaidApp(overlay, args, popup, span);
      span.setAttr('connector.outcome', outcome);
      return outcome;
    } catch (error) {
      popup?.close();
      // Do not copy third-party errors or Connect URLs into telemetry.
      span.error('Pipedream connection failed');
      throw error;
    }
  });
}

/**
 * The overlay for `appSlug`, or none when the overlay list cannot be read: a
 * backend without the overlay route still connects through Pipedream, and
 * one with it refuses overlaid apps there itself.
 */
async function lookUpOverlay(
  appSlug: string,
  span: Span
): Promise<PipedreamOverlayResponse | undefined> {
  const overlays = await ResultAsync.fromPromise(
    queryClient.ensureQueryData(pipedreamOverlaysQueryOptions()),
    () => ({ kind: 'overlays-unavailable' as const })
  );
  if (overlays.isErr()) {
    span.setAttr('connector.overlays_unavailable', true);
    return undefined;
  }
  return overlays.value.find((overlay) => overlay.app_slug === appSlug);
}

const GITHUB_APP_SLUG = 'github';

/** Whether `overlay` is GitHub, which the account link authorizes. */
function linksGithub(overlay: PipedreamOverlayResponse) {
  return overlay.app_slug === GITHUB_APP_SLUG;
}

/**
 * Link the user's GitHub account, which the backend reads to authorize
 * GitHub's MCP server. The page leaves for GitHub and returns after the
 * link, so this resolves `'closed'`.
 */
async function connectGithubLink(span: Span): Promise<PipedreamConnectOutcome> {
  const linked = await span.span('github.link', async () =>
    linkGithubAccount('Failed to connect GitHub')
  );
  if (!linked) return 'closed';
  await queryClient.invalidateQueries({
    queryKey: mcpServersQueryOptions().queryKey,
  });
  return 'connected';
}

const OVERLAY_AUTH_POLL_MS = 2000;
// Matches the backend's pending-authorization lifetime.
const OVERLAY_AUTH_TIMEOUT_MS = 10 * 60 * 1000;

function currentUserId() {
  return queryClient.getQueryData<UserInfoData>(authKeys.userInfo.queryKey)?.id;
}

/**
 * Authorize an overlaid app's own MCP server in `popup` (or the system
 * browser), then wait for the server list to show it authorized. The
 * callback page cannot message this tab, so the list is re-read until the
 * grant lands, the tab is closed, or the pending authorization expires.
 */
async function connectOverlaidApp(
  overlay: PipedreamOverlayResponse,
  args: Parameters<typeof connectPipedreamApp>[0],
  popup: Window | null,
  span: Span
): Promise<PipedreamConnectOutcome> {
  const userId = currentUserId();
  const started = await span.span('mcp.auth_start', async () =>
    throwOnErr(
      async () =>
        await cognitionApiServiceClient.startMcpAuth({
          server_url: overlay.server_url,
          server_name: args.serverName ?? overlay.app_slug,
        })
    )
  );
  if (currentUserId() !== userId) {
    popup?.close();
    return 'closed';
  }
  assignOauthUrl(popup, started.authorization_url);

  const consent = span.span('mcp.consent');
  try {
    const deadline = Date.now() + OVERLAY_AUTH_TIMEOUT_MS;
    while (Date.now() < deadline && currentUserId() === userId) {
      const closed = popup?.closed ?? false;
      const servers = await consent.run(() =>
        queryClient.fetchQuery({
          ...mcpServersQueryOptions(),
          staleTime: 0,
        })
      );
      if (overlaidSlugsConnected([overlay], servers).length > 0) {
        return 'connected';
      }
      if (closed) return 'closed';
      await new Promise((resolve) => setTimeout(resolve, OVERLAY_AUTH_POLL_MS));
    }
    return 'closed';
  } finally {
    consent.end();
  }
}

async function connectPipedreamAccount(
  args: Parameters<typeof connectPipedreamApp>[0],
  popup: Window | null,
  span: Span
): Promise<PipedreamConnectOutcome> {
  if (pipedreamUnsupported) {
    popup?.close();
    return 'unsupported';
  }

  const userId = currentUserId();
  const token = await span.span('pipedream.token', async () =>
    cognitionApiServiceClient.createPipedreamToken({ app_slug: args.appSlug })
  );
  if (token.isErr()) {
    popup?.close();
    if (token.error.some((e) => e.code === PIPEDREAM_DISABLED)) {
      pipedreamUnsupported = true;
      return 'unsupported';
    }
    throw new ThrownResultError(token.error);
  }
  const start = token.value;
  if (start.flow === 'redirect') {
    connectsByRedirect = true;
    span.setAttr('connector.flow', 'redirect');
    return connectByRedirect(start, args, popup, span, userId);
  }
  span.setAttr('connector.provider', start.provider ?? 'pipedream');
  if (start.provider === 'connect' && start.connect_url) {
    return connectThroughMacroConnect(args, start.connect_url, popup, span);
  }
  popup?.close();
  const connectToken = start.token;
  if (!connectToken) throw new Error('Pipedream returned no connect token');

  if (currentUserId() !== userId) return 'closed';
  let ui: PipedreamConnectUI | undefined;
  const consented = await span.span(
    'pipedream.consent',
    async () =>
      new Promise<ConsentResult>((resolve) => {
        ui = openPipedreamConnectUI({
          token: connectToken,
          app: args.appSlug,
          container: args.container,
          // 'error' events are shown inside the Connect UI itself; the user
          // can retry there or close, so they don't settle the flow.
          onEvent: (event) => {
            if (event.type !== 'error') resolve(event);
          },
        });
      })
  );
  try {
    if (currentUserId() !== userId) return 'closed';
    const connection =
      consented.type === 'success'
        ? await span.span('pipedream.register', async () =>
            throwOnErr(
              async () =>
                await cognitionApiServiceClient.completePipedreamConnection({
                  account_id: consented.accountId,
                  server_name: args.serverName,
                  intent: args.intent,
                  purpose: args.purpose,
                })
            )
          )
        : await recoverUnreportedConnection(args, span);
    if (!connection || currentUserId() !== userId) return 'closed';
    return await registerConnection(connection, args);
  } finally {
    ui?.close();
  }
}

/** Store a completed connection, refusing one for an app nobody asked for. */
async function registerConnection(
  connection: PipedreamConnectionResponse,
  args: Parameters<typeof connectPipedreamApp>[0]
): Promise<PipedreamConnectOutcome> {
  if (
    !pipedreamSlugsMatch(connection.app_slug, args.appSlug) ||
    !connection.enabled
  ) {
    throw new Error('The requested connector was not enabled');
  }
  upsertConnection(connection);
  await invalidateConnections();
  return 'connected';
}

const REDIRECT_COMPLETE_POLL_MS = 2000;
// How long a redirect consent may take before the flow is given up.
const REDIRECT_COMPLETE_TIMEOUT_MS = 10 * 60 * 1000;

/**
 * Send the user to the provider's consent page in `popup` (or the system
 * browser), then complete the pending account once they finish. The consent
 * page cannot message this tab, so completion is retried until the account
 * is active (the backend answers 404 until then), the tab is closed, or the
 * flow times out.
 */
async function connectByRedirect(
  start: Extract<PipedreamTokenResponse, { flow: 'redirect' }>,
  args: Parameters<typeof connectPipedreamApp>[0],
  popup: Window | null,
  span: Span,
  userId: string | undefined
): Promise<PipedreamConnectOutcome> {
  if (currentUserId() !== userId) {
    popup?.close();
    return 'closed';
  }
  assignOauthUrl(popup, start.redirect_url);

  const consent = span.span('pipedream.consent');
  try {
    const deadline = Date.now() + REDIRECT_COMPLETE_TIMEOUT_MS;
    while (Date.now() < deadline && currentUserId() === userId) {
      const closed = popup?.closed ?? false;
      const result =
        await cognitionApiServiceClient.completePipedreamConnection({
          account_id: start.account_id,
          server_name: args.serverName,
          intent: args.intent,
          purpose: args.purpose,
        });
      if (result.isOk()) {
        popup?.close();
        if (currentUserId() !== userId) return 'closed';
        return await registerConnection(result.value, args);
      }
      if (!result.error.some((e) => e.code === 'NOT_FOUND')) {
        throw new ThrownResultError(result.error);
      }
      if (closed) return 'closed';
      await new Promise((resolve) =>
        setTimeout(resolve, REDIRECT_COMPLETE_POLL_MS)
      );
    }
    return 'closed';
  } finally {
    consent.end();
  }
}

type ConsentResult = Exclude<PipedreamConnectEvent, { type: 'error' }>;

const MACRO_CONNECT_POLL_MS = 2000;
// Matches Connect's session lifetime.
const MACRO_CONNECT_TIMEOUT_MS = 10 * 60 * 1000;

/**
 * Run Macro Connect's consent page in `popup`, then
 * ask the backend to record the connection until Connect confirms it, the
 * tab is closed, or the session expires. Connect's redirect page cannot
 * message this tab, so completion is polled, as for overlaid apps.
 */
async function connectThroughMacroConnect(
  args: Parameters<typeof connectPipedreamApp>[0],
  connectUrl: string,
  popup: Window | null,
  span: Span
): Promise<PipedreamConnectOutcome> {
  const userId = currentUserId();
  assignOauthUrl(popup, connectUrl);
  return span.span('macro_connect.consent', async () => {
    const deadline = Date.now() + MACRO_CONNECT_TIMEOUT_MS;
    while (Date.now() < deadline && currentUserId() === userId) {
      const closed = popup?.closed ?? false;
      const result = await cognitionApiServiceClient.completeMacroConnect({
        app_slug: args.appSlug,
        server_name: args.serverName,
      });
      if (result.isOk()) {
        if (currentUserId() !== userId) return 'closed';
        upsertConnection(result.value);
        await invalidateConnections();
        return 'connected';
      }
      if (!result.error.some((e) => e.code === 'NOT_FOUND')) {
        throw new ThrownResultError(result.error);
      }
      if (closed) return 'closed';
      await new Promise((resolve) =>
        setTimeout(resolve, MACRO_CONNECT_POLL_MS)
      );
    }
    return 'closed';
  });
}

/**
 * Pipedream's Connect UI drops its success message when an OAuth provider
 * severs the consent popup's opener, reporting only a close although the
 * account exists. Ask the backend to find and register that account.
 */
async function recoverUnreportedConnection(
  args: Parameters<typeof connectPipedreamApp>[0],
  span: Span
): Promise<PipedreamConnectionResponse | undefined> {
  return span.span('pipedream.recover', async (recover) => {
    const result = await cognitionApiServiceClient.recoverPipedreamConnection({
      app_slug: args.appSlug,
      server_name: args.serverName,
    });
    if (result.isErr()) {
      if (!result.error.some((e) => e.code === 'NOT_FOUND')) {
        throw new ThrownResultError(result.error);
      }
      recover.setAttr('connector.recovered', false);
      return undefined;
    }
    recover.setAttr('connector.recovered', true);
    return result.value;
  });
}
