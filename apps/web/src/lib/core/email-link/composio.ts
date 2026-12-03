import { INBOX_LIMIT_REACHED_CODE } from '@core/constant/inbox-limit';
import { assignOauthUrl, reserveOauthPopup } from '@core/pipedream/oauth-popup';
import type { ConsentScopes } from '@service-auth/client';
import { COMPOSIO_MAIL_DISABLED, emailClient } from '@service-email/client';
import type { Toolkit } from '@service-email/generated/schemas';

export type ComposioMailOutcome =
  | { kind: 'connected'; linkId: string }
  | { kind: 'closed' }
  | { kind: 'unsupported' }
  | { kind: 'inbox-limit' }
  | { kind: 'failed'; message: string };

// Learned from the first start: a deployment without Composio answers 501,
// and later connects go straight to the provider's own consent page.
let composioUnsupported = false;

export function composioMailUnsupported() {
  return composioUnsupported;
}

const COMPLETE_POLL_MS = 2000;
// How long a consent may take before the flow is given up.
const COMPLETE_TIMEOUT_MS = 10 * 60 * 1000;

type StepOutcome =
  | { kind: 'connected'; linkId: string }
  | Exclude<ComposioMailOutcome, { kind: 'connected' }>;

/**
 * Send the user to Composio's consent page for `toolkit` in `popup`, then
 * complete the pending account once they finish. The consent page cannot
 * message this tab, so completion is retried until the account is active
 * (the backend answers 404 until then), the tab is closed, or it times out.
 */
async function connectToolkit(
  toolkit: Toolkit,
  popup: Window | null,
  linkId?: string
): Promise<StepOutcome> {
  const started = await emailClient.startComposioLink({
    toolkit,
    link_id: linkId,
  });
  if (started.isErr()) {
    if (started.error.some((e) => e.code === COMPOSIO_MAIL_DISABLED)) {
      composioUnsupported = true;
      return { kind: 'unsupported' };
    }
    return { kind: 'failed', message: 'Failed to start inbox connection' };
  }
  assignOauthUrl(popup, started.value.redirect_url);

  const deadline = Date.now() + COMPLETE_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const closed = popup?.closed ?? false;
    const completed = await emailClient.completeComposioLink({
      toolkit,
      connected_account_id: started.value.connected_account_id,
      link_id: linkId,
    });
    if (completed.isOk()) {
      return { kind: 'connected', linkId: completed.value.link_id };
    }
    if (completed.error.some((e) => e.code === INBOX_LIMIT_REACHED_CODE)) {
      return { kind: 'inbox-limit' };
    }
    if (!completed.error.some((e) => e.code === 'NOT_FOUND')) {
      return {
        kind: 'failed',
        message: completed.error[0]?.message ?? 'Failed to connect inbox',
      };
    }
    if (closed) return { kind: 'closed' };
    await new Promise((resolve) => setTimeout(resolve, COMPLETE_POLL_MS));
  }
  return { kind: 'closed' };
}

/**
 * Connect a mailbox through Composio. Gmail connects mail first and then
 * Google Calendar for the same inbox, in the same tab; Outlook connects mail
 * and calendar at once. `scopes: 'calendar'` with `reconnectLinkId` adds only
 * Google Calendar to an existing Gmail inbox.
 *
 * Call inside the click that starts the flow, so the consent tab opens.
 * Resolves `unsupported` when the deployment has no Composio; the caller
 * then uses the provider's own consent page.
 */
export async function connectMailThroughComposio(args: {
  provider: 'GMAIL' | 'OUTLOOK';
  scopes: ConsentScopes;
  reconnectLinkId?: string;
}): Promise<ComposioMailOutcome> {
  if (composioUnsupported) return { kind: 'unsupported' };
  const popup = reserveOauthPopup();
  try {
    if (
      args.provider === 'GMAIL' &&
      args.scopes === 'calendar' &&
      args.reconnectLinkId
    ) {
      return await connectToolkit(
        'googlecalendar',
        popup,
        args.reconnectLinkId
      );
    }
    const mail = await connectToolkit(
      args.provider === 'GMAIL' ? 'gmail' : 'outlook',
      popup
    );
    if (mail.kind !== 'connected' || args.provider !== 'GMAIL') return mail;
    // Mail is connected either way; a calendar consent the user leaves can
    // be finished later from the inbox's settings.
    const calendar = await connectToolkit('googlecalendar', popup, mail.linkId);
    if (calendar.kind === 'failed') {
      return {
        kind: 'failed',
        message: 'Inbox connected, but Google Calendar was not',
      };
    }
    return mail;
  } finally {
    popup?.close();
  }
}
