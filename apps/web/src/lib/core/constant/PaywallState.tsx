import { docsUrl } from '@app/constants/docs-links';
import { createSignal } from 'solid-js';
import { amalgamentSurfaces, isFeatureEnabled } from './featureFlags';

const DAILY_LIMIT = 5;

export enum PaywallKey {
  PROJECT_LIMIT = 'PROJECT_LIMIT',
  FILE_LIMIT = 'FILE_LIMIT',
  IMAGE_LIMIT = 'IMAGE_LIMIT',
  CHAT_LIMIT = 'CHAT_LIMIT',
  O1_LIMIT = 'O1_LIMIT',
  CANVAS_CLIKED = 'CANVAS_CLIKED',
  SAVED_PROMPT = 'SAVED_PROMPT',
  REMOVE_SIGNATURE = 'REMOVE_SIGNATURE',
  MULTI_INBOX = 'MULTI_INBOX',
  TEAMS = 'TEAMS',
}

export type PaywallMessageMetadata = {
  title: string;
  description: string;
  learnMoreUrl?: string;
  learnMoreSubject?: string;
};

export const PaywallMessages: Record<PaywallKey, PaywallMessageMetadata> = {
  [PaywallKey.PROJECT_LIMIT]: {
    title: 'Folder limit reached',
    description:
      'Upgrade to create more folders and keep organizing your workspace.',
    learnMoreUrl: docsUrl('/product/drive'),
    learnMoreSubject: 'folders',
  },
  [PaywallKey.FILE_LIMIT]: {
    title: 'File limit reached',
    description: 'Upgrade for more storage and room for all of your documents.',
  },
  [PaywallKey.CHAT_LIMIT]: {
    title: 'Chat limit reached',
    description:
      'Upgrade to keep creating agent chats with access to every AI model.',
    learnMoreUrl: docsUrl('/product/agents'),
    learnMoreSubject: 'agents',
  },
  [PaywallKey.IMAGE_LIMIT]: {
    title: 'Image processing limit reached',
    description: `You’ve used ${DAILY_LIMIT} AI image processing requests today. Upgrade for higher limits.`,
    learnMoreUrl: docsUrl('/product/agents'),
    learnMoreSubject: 'agents',
  },
  [PaywallKey.O1_LIMIT]: {
    title: 'Smart models require Pro or Max',
    description: 'Upgrade to use the most capable AI models.',
    learnMoreUrl: docsUrl('/product/agents'),
    learnMoreSubject: 'agents',
  },
  [PaywallKey.CANVAS_CLIKED]: {
    title: 'AI canvases require Pro or Max',
    description:
      'Upgrade to generate diagrams, whiteboards, and visual drafts with AI.',
    learnMoreUrl: docsUrl('/product/canvas'),
    learnMoreSubject: 'canvases',
  },
  [PaywallKey.SAVED_PROMPT]: {
    title: 'Saved prompts require Pro or Max',
    description: 'Upgrade to save reusable prompts for faster workflows.',
    learnMoreUrl: docsUrl('/product/snippets'),
    learnMoreSubject: 'saved prompts',
  },
  [PaywallKey.REMOVE_SIGNATURE]: {
    title: 'Remove the email signature',
    description: 'Upgrade to send emails without the added signature.',
    learnMoreUrl: docsUrl('/product/email'),
    learnMoreSubject: 'email',
  },
  [PaywallKey.MULTI_INBOX]: {
    title: 'Connect more inboxes',
    description: 'Upgrade your plan to connect more than two inboxes.',
    learnMoreUrl: docsUrl('/product/home'),
    learnMoreSubject: 'multiple inboxes',
  },
  [PaywallKey.TEAMS]: {
    title: 'Collaborate with your team',
    description:
      'Upgrade to create a team, invite members, and manage access together.',
    learnMoreUrl: docsUrl('/account/teams'),
    learnMoreSubject: 'teams',
  },
};

/**
 * What a paywall trigger shows when the organization pays through credits on
 * the account site, where Macro's plans are never offered:
 * - `none`: a Macro Free-plan limit the server does not enforce (or a
 *   trigger that cannot fire there), so nothing opens.
 * - `credits`: the server refused AI for lack of credits; buy them on the
 *   account site.
 * - `notice`: a limit the server enforces that credits do not lift; explain
 *   it, sell nothing.
 */
export type AccountLimit =
  | { kind: 'none' }
  | { kind: 'credits' | 'notice'; title: string; description: string };

// Typed credit refusals open the AI usage limit dialog instead; an untyped
// 402 or 403 here may be credits or a model the plan does not cover.
const CREDITS_LIMIT: AccountLimit = {
  kind: 'credits',
  title: 'AI is not available right now',
  description:
    'Your organization may be out of AI credits. Check its balance on the account site.',
};

export const ACCOUNT_LIMITS: Record<PaywallKey, AccountLimit> = {
  // Fires on any 403 from document storage, which counts no files.
  [PaywallKey.FILE_LIMIT]: { kind: 'none' },
  [PaywallKey.PROJECT_LIMIT]: { kind: 'none' },
  [PaywallKey.IMAGE_LIMIT]: { kind: 'none' },
  [PaywallKey.CANVAS_CLIKED]: { kind: 'none' },
  [PaywallKey.SAVED_PROMPT]: { kind: 'none' },
  // No Macro signature is added to outgoing mail.
  [PaywallKey.REMOVE_SIGNATURE]: { kind: 'none' },
  [PaywallKey.TEAMS]: { kind: 'none' },
  // A refused chat is most often an AI refusal, paid from credits.
  [PaywallKey.CHAT_LIMIT]: CREDITS_LIMIT,
  // A prepaid server offers every model to every user, so nothing is locked.
  [PaywallKey.O1_LIMIT]: { kind: 'none' },
  [PaywallKey.MULTI_INBOX]: {
    kind: 'notice',
    title: 'Inbox limit reached',
    description: 'You can connect up to two inboxes.',
  },
};

/** The account-site treatment of a paywall trigger; no key is a payment refusal. */
export function accountLimit(key: PaywallKey | null | undefined): AccountLimit {
  return key ? ACCOUNT_LIMITS[key] : CREDITS_LIMIT;
}

const [paywallOpen, setPaywallOpen] = createSignal(false);
// export const [paywallOpen, setPaywallOpen] = createControlledOpenSignal(false);
const [limitReached, _setLimitReached] = createSignal(false);
const [paywallKey, setPaywallKey] = createSignal<PaywallKey | null>(null);

export const usePaywallState = () => {
  const showPaywall = (errorKey?: PaywallKey | null) => {
    if (
      isFeatureEnabled(amalgamentSurfaces) &&
      accountLimit(errorKey).kind === 'none'
    )
      return;
    if (errorKey) {
      setPaywallKey(errorKey);
    }
    setPaywallOpen(true);
  };

  const hidePaywall = () => {
    setPaywallOpen(false);
    setPaywallKey(null);
  };
  return { paywallOpen, showPaywall, hidePaywall, limitReached, paywallKey };
};
