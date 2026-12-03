/**
 * How many inboxes one person may connect, across Gmail, Outlook and Composio
 * mail. The backend enforces it (`email::domain::inbox_entitlement`) and
 * answers a new connection past it with HTTP 409; these mirror its message and
 * code so every add-inbox path says the same thing.
 */
export const INBOX_LIMIT_REACHED_CODE = 'INBOX_LIMIT_REACHED' as const;

export const INBOX_LIMIT_MESSAGE =
  'You can connect up to 5 inboxes. Disconnect one in Settings to add another.';
