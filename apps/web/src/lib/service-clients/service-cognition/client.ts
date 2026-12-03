import { FREE_DEFAULT_MODEL } from '@core/component/AI/constant';
import { SERVER_HOSTS } from '@core/constant/servers';
import { setCachedInputStore } from '@core/store/cacheChatInput';
import { cache } from '@core/util/cache';
import {
  type FetchWithTokenErrorCode,
  fetchWithToken,
} from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import type { SafeFetchInit } from '@core/util/safeFetch';
import type { DocumentTextPart } from '@service-cognition/generated/schemas/documentTextPart';
import type { Result } from 'neverthrow';
import {
  type AI_USAGE_LIMIT_ERROR,
  aiUsageErrorResponseHandler,
} from '../ai-usage-limit';
import type { AddServerRequest } from './generated/schemas/addServerRequest';
import type { DatabaseQueryAnswer } from './generated/schemas/databaseQueryAnswer';
import type { DatabaseQueryRequest } from './generated/schemas/databaseQueryRequest';
import type { GetBatchPreviewRequest } from './generated/schemas/getBatchPreviewRequest';
import type { GetBatchPreviewResponse } from './generated/schemas/getBatchPreviewResponse';
import type { GetChatPermissionsResponse } from './generated/schemas/getChatPermissionsResponse';
import type { GetChatResponse } from './generated/schemas/getChatResponse';
import type { GetChatsForAttachmentResponse } from './generated/schemas/getChatsForAttachmentResponse';
import type { PatchChatRequest } from './generated/schemas/patchChatRequest';
import type { PipedreamCatalogResponse } from './generated/schemas/pipedreamCatalogResponse';
import type { PipedreamOverlayResponse } from './generated/schemas/pipedreamOverlayResponse';
import type { PipedreamTokenConnectRequest } from './generated/schemas/pipedreamTokenConnectRequest';
import type { ServerResponse } from './generated/schemas/serverResponse';
import type { StartAuthRequest } from './generated/schemas/startAuthRequest';
import type { StartAuthResponse } from './generated/schemas/startAuthResponse';
import type { StopChatStreamRequest } from './generated/schemas/stopChatStreamRequest';
import type { StopChatStreamResponse } from './generated/schemas/stopChatStreamResponse';
import type { StructuredCompletionRequest } from './generated/schemas/structuredCompletionRequest';
import type { StructuredCompletionResponse } from './generated/schemas/structuredCompletionResponse';
import type { UpdateServerRequest } from './generated/schemas/updateServerRequest';

/** Why a connection exists: kept, or connected once to import. */
export type ConnectionPurpose = 'keep' | 'one_time_import';

/** An app connected once to import and disconnected after a clean import. */
export type DisconnectedAfterImport = {
  app_slug: string;
  server_name: string;
  disconnected_at: string;
  /** What to tell the person, including how to revoke it in the app. */
  note: string;
};

/**
 * What a share of a connection lets a teammate do. `routine_drafts` lets
 * team routines create drafts in the owner's mailbox and nothing else; it
 * never reaches a person's AI.
 */
export type ShareMode = 'read_only' | 'read_write' | 'routine_drafts';

/** Who a share reaches: the whole team, or one member of it. */
export type ShareGrantee =
  | { kind: 'team' }
  | { kind: 'member'; user_id: string };

/** A live grant on the caller's connection. */
export type ConnectionShare = {
  id: string;
  app_slug: string;
  grantee: ShareGrantee;
  mode: ShareMode;
  /** For a `routine_drafts` grant, the one routine it reaches. */
  routine_id?: string | null;
  created_at: string;
};

/** A connection a teammate shared with the caller. */
export type SharedConnection = {
  owner_id: string;
  app_slug: string;
  server_name: string;
  mode: ShareMode;
};

/** One use of a connection through a share; never its content. */
export type ShareUse = {
  owner_id: string;
  app_slug: string;
  grantee_id: string;
  tool: string;
  outcome: 'pending' | 'ok' | 'error' | 'refused';
  used_at: string;
};

/** A live grant on one of the caller's custom MCP servers. */
export type McpServerShare = {
  id: string;
  url: string;
  grantee: ShareGrantee;
  mode: ShareMode;
  created_at: string;
};

/** A custom MCP server a teammate shared with the caller; never its URL. */
export type SharedMcpServer = {
  key: string;
  owner_id: string;
  server_name: string;
  mode: ShareMode;
  hidden: boolean;
};

/** One use of a custom MCP server through a share; never its content. */
export type McpServerShareUse = {
  key: string;
  owner_id: string;
  grantee_id: string;
  tool: string;
  outcome: 'pending' | 'ok' | 'error' | 'refused';
  used_at: string;
};

/**
 * A connect an agent asked for (`/pipedream/mcp/intents/{id}`). Hand-typed
 * until the cognition schema is regenerated.
 */
export type ConnectIntent = {
  id: string;
  appSlug: string;
  purpose: ConnectionPurpose;
  open: boolean;
  expiresAt: string;
};

const dcsHost: string = SERVER_HOSTS['cognition-service'];

type WithChatId = { chat_id: string };
type WithProjectId = { project_id: string };

function dcsFetch(
  url: string,
  init?: SafeFetchInit
): Promise<Result<void, ResultError<FetchWithTokenErrorCode>[]>>;
function dcsFetch<T extends ObjectLike>(
  url: string,
  init?: SafeFetchInit
): Promise<Result<T, ResultError<FetchWithTokenErrorCode>[]>>;
function dcsFetch<T extends ObjectLike = never>(
  url: string,
  init?: SafeFetchInit
):
  | Promise<Result<T, ResultError<FetchWithTokenErrorCode>[]>>
  | Promise<Result<void, ResultError<FetchWithTokenErrorCode>[]>> {
  return fetchWithToken<T>(`${dcsHost}${url}`, init);
}
type Success = { success: boolean };

type IdMappingResponse = { target_id: string | null };

// Hand-written mirrors of the DCS OpenAPI types for the Pipedream MCP
// connector endpoints (`/pipedream/mcp/*`); replace with the orval-generated
// schemas on the next client regeneration.
/** The backend holding a connection's grant. */
export type PipedreamProvider = 'pipedream' | 'connect';
export type PipedreamConnectionResponse = {
  app_slug: string;
  server_name: string;
  enabled: boolean;
  provider?: PipedreamProvider;
};
export type PipedreamUpdateRequest = {
  app_slug: string;
  server_name?: string;
  enabled?: boolean;
};
export type PipedreamTokenRequest = {
  /** With it, an app Macro Connect serves may answer with a Connect URL. */
  app_slug?: string;
};
/**
 * How a started connect flow continues: a Pipedream Connect token for the
 * hosted Connect UI, for `provider: 'connect'` a Macro Connect URL, or a
 * redirect to the provider's consent page whose pending account is then
 * completed. Older backends send no `flow`; they are the hosted UI.
 */
export type PipedreamTokenResponse =
  | {
      flow?: 'hosted_ui';
      provider?: PipedreamProvider;
      token?: string | null;
      expires_at?: string | null;
      connect_link_url?: string | null;
      connect_url?: string | null;
    }
  | {
      flow: 'redirect';
      redirect_url: string;
      account_id: string;
    };
export type PipedreamConnectCompleteRequest = {
  app_slug: string;
  server_name?: string;
};
export type PipedreamCompleteRequest = {
  account_id: string;
  server_name?: string;
};
export type PipedreamRecoverRequest = {
  app_slug: string;
  server_name?: string;
};
export type { PipedreamCatalogEntryResponse } from './generated/schemas/pipedreamCatalogEntryResponse';
export type { PipedreamCatalogResponse } from './generated/schemas/pipedreamCatalogResponse';
export type { PipedreamOverlayResponse } from './generated/schemas/pipedreamOverlayResponse';

/** Error code for deployments where Pipedream MCP connect is not configured. */
export const PIPEDREAM_DISABLED = 'PIPEDREAM_DISABLED' as const;
/** The backend refused a pasted token; its message says why. */
export const TOKEN_REFUSED = 'TOKEN_REFUSED' as const;

export const cognitionApiServiceClient = {
  /** Creates a mapping from source_id to target_id */
  async createIdMapping(args: { source_id: string; target_id: string }) {
    const { source_id, target_id } = args;
    return (
      await dcsFetch<{ success: boolean }>(`/id_mapping/${source_id}`, {
        method: 'POST',
        body: JSON.stringify({ target_id }),
      })
    ).map((result) => result);
  },

  /** Gets the target_id for a given source_id */
  async getIdMapping(args: { source_id: string }) {
    const { source_id } = args;
    return (
      await dcsFetch<IdMappingResponse>(`/id_mapping/${source_id}`, {
        method: 'GET',
      })
    ).map((result) => result.target_id);
  },

  getChat: cache(
    async function getChat(args: WithChatId) {
      const { chat_id } = args;
      return (
        await dcsFetch<GetChatResponse>(`/chats/${chat_id}`, {
          method: 'GET',
        })
      ).map((result) => result);
    },
    {
      seconds: 5,
    }
  ),

  async editChatProject(args: WithChatId & WithProjectId) {
    const { chat_id, project_id } = args;
    return (
      await dcsFetch<{ success: boolean }>(`/chats/${chat_id}`, {
        method: 'PATCH',
        body: JSON.stringify({
          projectId: project_id,
        }),
      })
    ).map(() => ({ success: true }));
  },

  async updateChatPermissions(args: PatchChatRequest & WithChatId) {
    const { chat_id, sharePermission } = args;
    return await dcsFetch(`/chats/${chat_id}`, {
      method: 'PATCH',
      body: JSON.stringify({
        sharePermission,
      }),
    });
  },
  async renameChat(args: WithChatId & { new_name: string }) {
    const { chat_id, new_name } = args;
    return (
      await dcsFetch<{ success: boolean }>(`/chats/${chat_id}`, {
        method: 'PATCH',
        body: JSON.stringify({
          name: new_name,
        }),
      })
    ).map(() => ({ success: true }));
  },
  async deleteChat(args: WithChatId) {
    const { chat_id } = args;
    const result = await dcsFetch(`/chats/${chat_id}`, {
      method: 'DELETE',
    });

    setCachedInputStore(chat_id, undefined);

    // delete chat returns a 200 with an empty body on success
    // which return INVALID_JSON error on response.json()
    // so we return no error instead to signal success
    if (
      result.isErr() &&
      result.error.some((error) => error.code === 'INVALID_JSON')
    )
      result;

    return result;
  },
  async getChatPermissions(args: { id: string }) {
    const { id } = args;
    return (
      await dcsFetch<GetChatPermissionsResponse>(`/chats/${id}/permissions`, {
        method: 'GET',
      })
    ).map((result) => result.permissions);
  },
  async permanentlyDeleteChat(args: WithChatId) {
    const { chat_id } = args;

    setCachedInputStore(chat_id, undefined);

    return await dcsFetch(`/chats/${chat_id}/permanent`, {
      method: 'DELETE',
    });
  },
  async revertDeleteChat(args: WithChatId) {
    const { chat_id } = args;
    return (
      await dcsFetch<Success>(`/chats/${chat_id}/revert_delete`, {
        method: 'PUT',
      })
    ).map((result) => result);
  },
  async getChatsForAttachment(args: { attachment_id: string }) {
    const { attachment_id } = args;
    return (
      await dcsFetch<GetChatsForAttachmentResponse>(
        `/attachments/${attachment_id}/chats`,
        {
          method: 'GET',
        }
      )
    ).map((result) => result);
  },

  getCitation: cache(
    async function getCitation(args) {
      return (await dcsFetch<DocumentTextPart>(`/citations/${args.id}`)).map(
        (result) => result
      );
    },
    {
      forever: true,
    }
  ),
  async getBatchChatPreviews(args: GetBatchPreviewRequest) {
    return (
      await dcsFetch<GetBatchPreviewResponse>(`/preview`, {
        method: 'POST',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },
  /** Stops an in-flight AI chat stream. The streaming task persists whatever
   * the user has already seen and emits StreamEnd. */
  async stopChatStream(args: StopChatStreamRequest) {
    return (
      await dcsFetch<StopChatStreamResponse>(`/stream/chat/message/stop`, {
        method: 'POST',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },

  async listMcpServers() {
    return (
      await dcsFetch<ServerResponse[]>(`/mcp/servers`, { method: 'GET' })
    ).map((result) => result);
  },

  async addMcpServer(args: AddServerRequest) {
    return (
      await dcsFetch<ServerResponse>(`/mcp/servers`, {
        method: 'POST',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },

  async updateMcpServer(args: UpdateServerRequest) {
    return (
      await dcsFetch<ServerResponse>(`/mcp/servers`, {
        method: 'PUT',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },

  async deleteMcpServer(args: { url: string }) {
    return await dcsFetch(`/mcp/servers?url=${encodeURIComponent(args.url)}`, {
      method: 'DELETE',
    });
  },

  async startMcpAuth(args: StartAuthRequest) {
    return (
      await dcsFetch<StartAuthResponse>(`/mcp/servers/auth/start`, {
        method: 'POST',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },

  async listPipedreamConnections() {
    return (
      await dcsFetch<PipedreamConnectionResponse[]>(
        `/pipedream/mcp/connections`,
        {
          method: 'GET',
        }
      )
    ).map((result) => result);
  },

  async updatePipedreamConnection(args: PipedreamUpdateRequest) {
    return (
      await dcsFetch<PipedreamConnectionResponse>(
        `/pipedream/mcp/connections`,
        {
          method: 'PUT',
          body: JSON.stringify(args),
        }
      )
    ).map((result) => result);
  },

  async deletePipedreamConnection(args: { app_slug: string }) {
    return await dcsFetch(
      `/pipedream/mcp/connections?app_slug=${encodeURIComponent(args.app_slug)}`,
      { method: 'DELETE' }
    );
  },

  /**
   * Start connecting an MCP connector: a Pipedream Connect token, or a
   * Macro Connect URL when the backend routes `app_slug` through Connect.
   * Answers with the {@link PIPEDREAM_DISABLED} error code on deployments
   * where Pipedream isn't configured (HTTP 501).
   */
  async createPipedreamToken(args: PipedreamTokenRequest = {}) {
    return (
      await fetchWithToken<PipedreamTokenResponse, typeof PIPEDREAM_DISABLED>(
        `${dcsHost}/pipedream/mcp/token`,
        {
          method: 'POST',
          body: JSON.stringify(args),
          errorResponseHandler: async (response) => {
            if (response.status === 501) {
              return {
                code: PIPEDREAM_DISABLED,
                message: 'Connections are not configured for this deployment',
              };
            }
            return {
              code: 'HTTP_ERROR',
              message: `HTTP error! status: ${response.status}`,
            };
          },
        }
      )
    ).map((result) => result);
  },

  /**
   * Register a connected account reported by the Pipedream Connect UI.
   * `intent` names the connect page's intent when an agent's link started
   * the flow, so the purpose the person confirmed is recorded.
   */
  /** Who the caller's connection to `app_slug` is shared with. */
  async listConnectionShares(args: { app_slug: string }) {
    return await dcsFetch<ConnectionShare[]>(
      `/pipedream/mcp/connections/shares?app_slug=${encodeURIComponent(args.app_slug)}`
    );
  },

  /** Share the caller's connection, replacing a grant to the same grantee. */
  async shareConnection(args: {
    app_slug: string;
    grantee: ShareGrantee;
    mode: ShareMode;
  }) {
    return await dcsFetch<ConnectionShare>(
      `/pipedream/mcp/connections/shares`,
      {
        method: 'POST',
        body: JSON.stringify(args),
      }
    );
  },

  async revokeConnectionShare(args: { id: string }) {
    return await dcsFetch(
      `/pipedream/mcp/connections/shares/${encodeURIComponent(args.id)}`,
      { method: 'DELETE' }
    );
  },

  /** Who used the caller's connection through a share, newest first. */
  async listConnectionShareUses(args: { app_slug: string }) {
    return await dcsFetch<ShareUse[]>(
      `/pipedream/mcp/connections/share-uses?app_slug=${encodeURIComponent(args.app_slug)}`
    );
  },

  /** Connections teammates shared with the caller. */
  async listSharedWithMe() {
    return await dcsFetch<SharedConnection[]>(`/pipedream/mcp/shared-with-me`);
  },

  /** The caller's own uses of connections shared with them. */
  async listMyShareUses() {
    return await dcsFetch<ShareUse[]>(`/pipedream/mcp/shared-with-me/uses`);
  },

  /** Who the caller's custom MCP server at `url` is shared with. */
  async listMcpServerShares(args: { url: string }) {
    return await dcsFetch<McpServerShare[]>(
      `/mcp/servers/shares?url=${encodeURIComponent(args.url)}`
    );
  },

  /** Share the caller's custom MCP server, replacing a grant to the same grantee. */
  async shareMcpServer(args: {
    url: string;
    grantee: ShareGrantee;
    mode: ShareMode;
  }) {
    return await dcsFetch<McpServerShare>(`/mcp/servers/shares`, {
      method: 'POST',
      body: JSON.stringify(args),
    });
  },

  async revokeMcpServerShare(args: { id: string }) {
    return await dcsFetch(
      `/mcp/servers/shares/${encodeURIComponent(args.id)}`,
      { method: 'DELETE' }
    );
  },

  /** Who used the caller's custom MCP server through a share, newest first. */
  async listMcpServerShareUses(args: { url: string }) {
    return await dcsFetch<McpServerShareUse[]>(
      `/mcp/servers/share-uses?url=${encodeURIComponent(args.url)}`
    );
  },

  /** Custom MCP servers teammates shared with the caller, hidden ones included. */
  async listMcpServersSharedWithMe() {
    return await dcsFetch<SharedMcpServer[]>(`/mcp/servers/shared-with-me`);
  },

  /** Hide a shared server from the caller's own tools, or show it again. */
  async hideSharedMcpServer(args: { key: string; hidden: boolean }) {
    return await dcsFetch(`/mcp/servers/shared-with-me/hidden`, {
      method: 'POST',
      body: JSON.stringify(args),
    });
  },

  /** Apps connected once to import and disconnected after it, recently. */
  async listDisconnectedAfterImport() {
    return (
      await dcsFetch<DisconnectedAfterImport[]>(
        `/pipedream/mcp/connections/disconnected-after-import`
      )
    ).map((result) => result);
  },

  async completePipedreamConnection(
    args: PipedreamCompleteRequest & {
      intent?: string;
      purpose?: ConnectionPurpose;
    }
  ) {
    return (
      await dcsFetch<PipedreamConnectionResponse>(`/pipedream/mcp/complete`, {
        method: 'POST',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },

  /**
   * The connect an agent asked the signed-in person to finish. Fails with
   * `NOT_FOUND` for an unknown, expired-and-gone, or someone else's link.
   */
  async readConnectionIntent(id: string) {
    return (
      await dcsFetch<ConnectIntent>(
        `/pipedream/mcp/intents/${encodeURIComponent(id)}`
      )
    ).map((result) => result);
  },

  /** Confirm (or change) a connect's purpose before the app's flow starts. */
  async confirmConnectionIntent(id: string, purpose: ConnectionPurpose) {
    return (
      await dcsFetch<ConnectIntent>(
        `/pipedream/mcp/intents/${encodeURIComponent(id)}/confirm`,
        { method: 'POST', body: JSON.stringify({ purpose }) }
      )
    ).map((result) => result);
  },

  /**
   * Record an app connected through Macro Connect. Fails with `NOT_FOUND`
   * until Connect lists the connection, so callers poll it.
   */
  async completeMacroConnect(args: PipedreamConnectCompleteRequest) {
    return (
      await dcsFetch<PipedreamConnectionResponse>(
        `/pipedream/mcp/connect/complete`,
        {
          method: 'POST',
          body: JSON.stringify(args),
        }
      )
    ).map((result) => result);
  },

  /**
   * Register an account a Connect flow created but the Connect UI never
   * reported. Fails with `NOT_FOUND` when there is none.
   */
  async recoverPipedreamConnection(args: PipedreamRecoverRequest) {
    return (
      await dcsFetch<PipedreamConnectionResponse>(`/pipedream/mcp/recover`, {
        method: 'POST',
        body: JSON.stringify(args),
      })
    ).map((result) => result);
  },

  /**
   * Connect an app whose auth is an API key or token the person pasted. A
   * refusal (the tool cannot take a token, needs more, or rejected it) is
   * {@link TOKEN_REFUSED} with the backend's explanation as its message.
   */
  async tokenConnectPipedreamApp(
    args: PipedreamTokenConnectRequest & { purpose?: ConnectionPurpose }
  ) {
    return (
      await fetchWithToken<PipedreamConnectionResponse, typeof TOKEN_REFUSED>(
        `${dcsHost}/pipedream/mcp/token-connect`,
        {
          method: 'POST',
          body: JSON.stringify(args),
          errorResponseHandler: async (response) => {
            if (response.status === 400) {
              const body: unknown = await response.json().catch(() => null);
              const message =
                body !== null &&
                typeof body === 'object' &&
                'message' in body &&
                typeof body.message === 'string'
                  ? body.message
                  : 'The token was not accepted';
              return { code: TOKEN_REFUSED, message };
            }
            return {
              code: 'HTTP_ERROR',
              message: `HTTP error! status: ${response.status}`,
            };
          },
        }
      )
    ).map((result) => result);
  },

  /**
   * Browse or search Pipedream apps in popularity order, including their
   * category labels for grouping.
   */
  async browsePipedreamCatalog(args: {
    search?: string;
    cursor?: string;
    limit?: number;
  }) {
    const params = new URLSearchParams();
    if (args.search) params.set('search', args.search);
    if (args.cursor) params.set('cursor', args.cursor);
    if (args.limit) params.set('limit', String(args.limit));
    const query = params.size > 0 ? `?${params}` : '';
    return (
      await dcsFetch<PipedreamCatalogResponse>(
        `/pipedream/mcp/catalog${query}`,
        {
          method: 'GET',
        }
      )
    ).map((result) => result);
  },

  /**
   * Catalog apps that connect through their own MCP server instead of
   * Pipedream; connect them with `startMcpAuth` against `server_url`.
   */
  async listPipedreamOverlays() {
    return (
      await dcsFetch<PipedreamOverlayResponse[]>(`/pipedream/mcp/overlays`, {
        method: 'GET',
      })
    ).map((result) => result);
  },

  async databaseQuery(args: DatabaseQueryRequest) {
    return fetchWithToken<DatabaseQueryAnswer, typeof AI_USAGE_LIMIT_ERROR>(
      `${dcsHost}/database-query`,
      {
        method: 'POST',
        body: JSON.stringify(args),
        errorResponseHandler: aiUsageErrorResponseHandler,
      }
    );
  },

  async structuredCompletion(args: StructuredCompletionRequest) {
    return (
      await fetchWithToken<
        StructuredCompletionResponse,
        typeof AI_USAGE_LIMIT_ERROR
      >(`${dcsHost}/structured-completion`, {
        method: 'POST',
        body: JSON.stringify(args),
        errorResponseHandler: aiUsageErrorResponseHandler,
      })
    ).map((result) => result);
  },
};

/**
 * A short title for `text`, through the admitted and metered structured
 * completion route. Any failure, including an organization out of credits,
 * means no title: the caller keeps its own default.
 */
export async function generateTitle(text: string): Promise<string | undefined> {
  const result = await cognitionApiServiceClient.structuredCompletion({
    model: FREE_DEFAULT_MODEL,
    prompt: text,
    additional_instructions:
      'Generate a concise and informative title that describes the text. A title is never longer than 4 words.',
    output_schema: {
      name: 'title',
      schema: {
        type: 'object',
        additionalProperties: false,
        required: ['title'],
        properties: { title: { type: 'string' } },
      },
    },
    toolset: { type: 'none' },
  });
  if (result.isErr() || result.value.outcome.status !== 'completed') {
    return undefined;
  }
  const value: unknown = result.value.outcome.result;
  if (
    typeof value === 'object' &&
    value !== null &&
    'title' in value &&
    typeof value.title === 'string'
  ) {
    return value.title.trim() || undefined;
  }
  return undefined;
}
