import { ROUTER_BASE_CONCAT, toBaseRelative } from '@app/constants/routerBase';
import { updateUserAuth } from '@core/auth';
import { toast } from '@core/component/Toast/Toast';
import {
  INBOX_LIMIT_MESSAGE,
  INBOX_LIMIT_REACHED_CODE,
} from '@core/constant/inbox-limit';
import { fireAndForget } from '@core/util/fireAndForget';
import { useInitGmailLink } from '@queries/auth';
import { useInitOutlookLink } from '@queries/auth/outlook-link';
import { invalidateUserInfo } from '@queries/auth/user-info';
import { invalidateComposioLinks } from '@queries/email/composio-links';
import { invalidateEmailLinks, useEmailLinksQuery } from '@queries/email/link';
import { queryReadyGate } from '@queries/gate';
import type { ConsentScopes } from '@service-auth/client';
import {
  ALREADY_INITIALIZED_CODE,
  emailClient,
  MAILBOX_IN_ANOTHER_TEAM_CODE,
  NO_GMAIL_GRANT_CODE,
  SHARED_INBOX_CONFLICT_CODE,
} from '@service-email/client';
import type {
  ListLinksResponse,
  ResyncResponse,
} from '@service-email/generated/schemas';
import type { UseQueryResult } from '@tanstack/solid-query';
import { err, okAsync, ResultAsync } from 'neverthrow';
import { createMemo, createSignal, getOwner } from 'solid-js';
import {
  type ComposioMailOutcome,
  composioMailUnsupported,
  connectMailThroughComposio,
} from './composio';
import { inboxAuthorizationUrl } from './consent';
import type { InboxAddition } from './link-outcome';
import { outlookConnectRoute } from './outlook-route';
import { selectEmailProvider } from './ProviderDialog';
import { rememberInboxLinkReturn } from './return-layout';

const [emailRefetchInterval, setEmailRefetchInterval] = createSignal<
  number | undefined
>();

function hasEmailLinks(query: UseQueryResult<ListLinksResponse, Error>) {
  if (!queryReadyGate(query)) {
    return false;
  }
  return query.data.links.length > 0;
}

export function useEmailLinksStatus() {
  const query = useEmailLinksQuery();
  return createMemo(() => {
    return hasEmailLinks(query);
  });
}

type EmailInitError =
  /** A new inbox would pass the per-person inbox limit. */
  | { tag: 'InboxLimitReached' }
  /** The email link has already been initialized*/
  | { tag: 'AlreadyInitialized' }
  /** No Gmail grant to provision from — scope declined at consent or grant removed. */
  | { tag: 'NoGmailGrant' }
  /** The mailbox is already connected by another user; confirm to share it. */
  | { tag: 'SharedInboxConflict'; emailAddress: string; ownerEmail: string }
  /** The mailbox is connected on another team; it cannot be shared across teams. */
  | { tag: 'MailboxInAnotherTeam' }
  | { tag: 'FailedToInitialize'; message: string };

function parseSharedInboxConflict(message: string): {
  emailAddress: string;
  ownerEmail: string;
} {
  try {
    const parsed = JSON.parse(message) as {
      emailAddress?: string;
      existingOwnerEmail?: string;
    };
    return {
      emailAddress: parsed.emailAddress ?? '',
      ownerEmail: parsed.existingOwnerEmail ?? '',
    };
  } catch {
    return { emailAddress: '', ownerEmail: '' };
  }
}

/**
 * Calls email service to start syncing and initialize a new email link.
 *
 * Pass `linkId` to complete a multi-inbox add via the `/link/gmail` flow — init will
 * read the `in_progress_user_link` row and provision a second `email_links` scoped to
 * that linked email. Omit for the first-time signup path.
 *
 * Pass `forceShare` to confirm promoting a mailbox another user already connected into
 * a shared inbox, after the user accepts the `SharedInboxConflict` prompt.
 *
 * @returns ok with the id of the inbox now accessible, err if syncing failed
 */
function initEmailLink(args?: {
  linkId?: string;
  forceShare?: boolean;
}): ResultAsync<string, EmailInitError> {
  return ResultAsync.fromSafePromise(
    emailClient.init({ linkId: args?.linkId, forceShare: args?.forceShare })
  ).andThen((initResult) => {
    if (initResult.isErr()) {
      if (isInboxLimitReached(initResult.error))
        return err<string, EmailInitError>({ tag: 'InboxLimitReached' });
      const conflict = initResult.error.find(
        (e) => e.code === SHARED_INBOX_CONFLICT_CODE
      );
      if (conflict) {
        const conflictError: EmailInitError = {
          tag: 'SharedInboxConflict',
          ...parseSharedInboxConflict(conflict.message),
        };
        return err<string, EmailInitError>(conflictError);
      }
      if (
        initResult.error.some((e) => e.code === MAILBOX_IN_ANOTHER_TEAM_CODE)
      ) {
        return err<string, EmailInitError>({ tag: 'MailboxInAnotherTeam' });
      }
      if (initResult.error.some((e) => e.code === NO_GMAIL_GRANT_CODE)) {
        return err<string, EmailInitError>({ tag: 'NoGmailGrant' });
      }
      const error: EmailInitError = initResult.error.some(
        (e) => e.code === ALREADY_INITIALIZED_CODE
      )
        ? { tag: 'AlreadyInitialized' }
        : { tag: 'FailedToInitialize', message: 'Failed to initialize' };
      return err<string, EmailInitError>(error);
    }
    return okAsync<string, EmailInitError>(initResult.value.link_id);
  });
}

/**
 * The time in ms between making a polling fetch for
 * new emails during the sync process.
 */
const EMAIL_POLLING_INTERVAL = 1_000;

/**
 * How long in ms we should poll for emails during the sync process.
 */
const EMAIL_POLLING_TIMEOUT = 20_000;

/**
 * Starts a polling fetch for new emails during the sync process.
 */
function startEmailPolling() {
  if (emailRefetchInterval()) return;
  setEmailRefetchInterval(EMAIL_POLLING_INTERVAL);
  setTimeout(() => {
    stopEmailPolling();
  }, EMAIL_POLLING_TIMEOUT);
}

/**
 * Stops the polling fetch for new emails during the sync process.
 */
function stopEmailPolling() {
  setEmailRefetchInterval(undefined);
}

/**
 * Disconnects the email service and invalidates the email links query.
 *
 * NOTE: only to be used in development
 *
 * @returns ok if the email service was disconnected, err if it failed to disconnect
 */
function disconnectEmail(): ResultAsync<void, 'failed-to-disconnect'> {
  return ResultAsync.fromSafePromise(emailClient.stopSync()).andThen(
    (response) =>
      response.isErr() ? err('failed-to-disconnect') : okAsync(void 0)
  );
}

/**
 * Enqueues a fresh backfill for a linked inbox. Idempotent on the backend: a
 * no-op when a backfill is already in progress.
 *
 * @returns ok with the resync response, err if it failed
 */
function resyncInbox(
  linkId: string
): ResultAsync<ResyncResponse, 'failed-to-resync'> {
  return ResultAsync.fromSafePromise(
    emailClient.resyncLink({ linkId })
  ).andThen((response) =>
    response.isErr() ? err('failed-to-resync') : okAsync(response.value)
  );
}

/**
 * Initializes email syncing, starts polling, and invalidates relevant queries.
 * Unlike useEmailLinks().initEmailLink, this does not require SolidJS context.
 */
export function initAndStartEmailSync() {
  const invalidations = async () => {
    invalidateEmailLinks();
    await updateUserAuth();
    await invalidateUserInfo();
  };

  return initEmailLink().map(startEmailPolling).map(invalidations);
}

/**
 * The backend allows each person a fixed number of inboxes and answers a new
 * connection past it with 409. The clients map that to
 * `INBOX_LIMIT_REACHED`; the add-inbox flow says so plainly, and the backend
 * stays the source of truth on the limit.
 */
function isInboxLimitReached(errors: ReadonlyArray<{ code: string }>): boolean {
  return errors.some((error) => error.code === INBOX_LIMIT_REACHED_CODE);
}

/**
 * The backend answers `POST /link/gmail` with 429 when the user has too many
 * incomplete link attempts in flight (each abandoned OAuth leaves a pending row
 * that expires after 24h). The auth client maps that to `TOO_MANY_PENDING_LINKS`
 * so the flow can explain the wait instead of a dead-end generic failure.
 */
function isTooManyPendingLinks(
  errors: ReadonlyArray<{ code: string }>
): boolean {
  return errors.some((error) => error.code === 'TOO_MANY_PENDING_LINKS');
}

const TOO_MANY_PENDING_LINKS_MESSAGE =
  'Too many inbox connections in progress.';

/** Report a Composio connection and refresh what it changed. */
function settleComposioOutcome(
  outcome: Exclude<ComposioMailOutcome, { kind: 'unsupported' }>
) {
  switch (outcome.kind) {
    case 'connected':
      toast.success('Inbox connected');
      break;
    case 'inbox-limit':
      toast.failure(INBOX_LIMIT_MESSAGE);
      return;
    case 'closed':
      return;
    case 'failed':
      toast.failure(outcome.message);
      break;
  }
  startEmailPolling();
  invalidateEmailLinks();
  invalidateComposioLinks();
  fireAndForget(invalidateUserInfo(), 'invalidate-user-info');
}

type AddInboxOptions = {
  scopes?: ConsentScopes;
  provider?: 'GMAIL' | 'OUTLOOK';
  reconnectLinkId?: string;
  emailAddress?: string;
};

/**
 * Starts the add-inbox flow: fetches the selected provider's authorization URL and
 * navigates the browser to the OAuth consent page. The callback returns to
 * `/inbox-link-callback`, which provisions the new link.
 *
 * `scopes` selects which permissions the consent screen asks for. Calendar
 * entry points and reconnects of previously enabled calendars request calendar
 * access. A healthy mailbox upgrade passes `calendar`; a revoked account needs
 * `gmail_and_calendar` to restore both capabilities.
 *
 * The current layout is stashed against the new link id so the callback
 * restores it.
 *
 * A plain add (mailbox consent, no account named) also records the inboxes
 * already connected, so a chooser that returns one of them is reported as
 * already connected instead of as a new account.
 */
export function useAddInboxFlow() {
  const owner = getOwner();
  const initGmailLink = useInitGmailLink();
  const initOutlookLink = useInitOutlookLink();
  const { query } = useEmailLinks();

  const initialize = (
    originalUrl: string,
    scopes: ConsentScopes,
    provider: 'GMAIL' | 'OUTLOOK',
    reconnectLinkId?: string
  ) =>
    provider === 'OUTLOOK'
      ? initOutlookLink.mutateAsync({
          originalUrl,
          calendar: scopes !== 'gmail',
          reconnectLinkId,
        })
      : initGmailLink.mutateAsync({ originalUrl, scopes, reconnectLinkId });

  // Reconnects, account hints, and calendar consent may target an existing
  // inbox on purpose, so only a plain add compares against connected ones.
  const plainAddition = async (
    provider: 'GMAIL' | 'OUTLOOK',
    scopes: ConsentScopes,
    options: AddInboxOptions | undefined
  ): Promise<InboxAddition | undefined> => {
    if (scopes !== 'gmail' || options?.reconnectLinkId || options?.emailAddress)
      return undefined;
    // Without the current list, an existing inbox would read as a new one.
    const links = queryReadyGate(query)
      ? query.data.links
      : (await query.refetch()).data?.links;
    if (!links) return undefined;
    return {
      provider,
      connectedInboxes: links.map((link) => ({
        id: link.id,
        emailAddress: link.email_address,
      })),
    };
  };

  return async (options?: AddInboxOptions) => {
    const scopes = options?.scopes ?? 'gmail';
    const provider = options?.provider ?? (await selectEmailProvider(owner));
    if (!provider) return;
    // Gmail always starts with Composio. Outlook starts there only when the
    // deployment has no Microsoft app of its own, or to reconnect an inbox
    // Composio already holds.
    const route =
      provider === 'OUTLOOK' && !composioMailUnsupported()
        ? await outlookConnectRoute(options?.reconnectLinkId)
        : 'composio';
    if (route === 'unavailable') {
      toast.failure('Failed to start inbox connection');
      return;
    }
    if (route === 'composio' && !composioMailUnsupported()) {
      const outcome = await connectMailThroughComposio({
        provider,
        scopes,
        reconnectLinkId: options?.reconnectLinkId,
      });
      if (outcome.kind !== 'unsupported') {
        settleComposioOutcome(outcome);
        return;
      }
    }
    const addition = await plainAddition(provider, scopes, options);
    const result = await initialize(
      `${window.location.origin}${ROUTER_BASE_CONCAT}inbox-link-callback`,
      scopes,
      provider,
      options?.reconnectLinkId
    );
    if (result.isOk()) {
      // Consent unloads the app; preserve the layout so the callback can put
      // it back.
      rememberInboxLinkReturn(result.value.link_id, {
        url: `${toBaseRelative(window.location.pathname)}${window.location.search}${window.location.hash}`,
        scopes,
        addition,
      });
      window.location.href = inboxAuthorizationUrl(
        result.value.authorization_url,
        options?.emailAddress
      );
    } else if (isInboxLimitReached(result.error)) {
      toast.failure(INBOX_LIMIT_MESSAGE);
    } else if (isTooManyPendingLinks(result.error)) {
      toast.failure(TOO_MANY_PENDING_LINKS_MESSAGE);
    } else {
      toast.failure('Failed to start inbox connection');
    }
  };
}

/**
 * Hooks for interacting with email links.
 */
export function useEmailLinks() {
  const invalidations = async () => {
    invalidateEmailLinks();
    await updateUserAuth();
    await invalidateUserInfo();
  };

  const query = useEmailLinksQuery();

  return {
    query: query,
    isConnected: () => hasEmailLinks(query),
    initEmailLink: (args?: { linkId?: string; forceShare?: boolean }) =>
      initEmailLink(args).map(async (linkId) => {
        startEmailPolling();
        await invalidations();
        return linkId;
      }),
    disconnect: () => disconnectEmail().andTee(invalidations),
    resyncInbox: (linkId: string) =>
      resyncInbox(linkId).andTee(() => invalidateEmailLinks()),
    invalidate: () => invalidateEmailLinks(),
    refetchInterval: emailRefetchInterval,
  };
}
