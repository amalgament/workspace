import { outlookConnectsNatively } from '@queries/auth/outlook-link';
import { isComposioLink } from '@queries/email/composio-links';

/**
 * Where an Outlook consent starts. `unavailable` means the deployment could
 * not say, and guessing could move an inbox to the other connection.
 */
export type OutlookRoute = 'native' | 'composio' | 'unavailable';

/**
 * Outlook connects through the deployment's own Microsoft app when it has
 * one. An inbox already connected through Composio reconnects through
 * Composio, so the reconnect repairs that link instead of failing against it.
 */
export async function outlookConnectRoute(
  reconnectLinkId?: string
): Promise<OutlookRoute> {
  if (reconnectLinkId && (await isComposioLink(reconnectLinkId)))
    return 'composio';
  const native = await outlookConnectsNatively();
  if (native === undefined) return 'unavailable';
  return native ? 'native' : 'composio';
}
