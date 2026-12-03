/**
 * Client for the `/content` routes on the cognition host (served by
 * `agent_harness_service`, mounted beside `/prospecting`). Hand-written mirror
 * of `content_scheduler::inbound::axum_router` and its `view` module; replace
 * with the generated schema on the next client regeneration.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import { fetchWithToken } from '@core/util/fetchWithToken';
import type { ObjectLike, ResultError } from '@core/util/result';
import { type BaseFetchErrorCode, statusError } from '@core/util/safeFetch';
import { z } from 'zod';

export type SocialPlatform =
  | 'facebook'
  | 'instagram'
  | 'linkedin'
  | 'twitter'
  | 'threads'
  | 'tiktok'
  | 'pinterest'
  | 'google_business_profile'
  | 'reddit';

export type PostStatus =
  | 'draft'
  | 'scheduled'
  | 'posting'
  | 'posted'
  | 'failed'
  | 'canceled';

export type ApprovalState = 'not_asked' | 'waiting' | 'approved' | 'declined';

export type DeliveryStatus =
  | 'pending'
  | 'sending'
  | 'posted'
  | 'failed'
  | 'unknown'
  | 'needs_approval';

/** The kind of problem a delivery hit; the message is the server's own. */
export type DeliveryErrorCategory =
  | 'not_connected'
  | 'account_changed'
  | 'media_changed'
  | 'media_unavailable'
  | 'invalid'
  | 'refused'
  | 'limited'
  | 'outcome_unknown'
  | 'not_sent';

export type DeliveryError = {
  category: DeliveryErrorCategory;
  message: string;
};

export type PostTarget = {
  platform: SocialPlatform;
  destination?: string;
};

export type PostDelivery = {
  platform: SocialPlatform;
  destination: string;
  status: DeliveryStatus;
  externalId?: string;
  error?: DeliveryError;
  attempts: number;
  postedAt?: string;
};

export type PostMedia = { documentId: string; versionId?: number };

export type PostContent = {
  title?: string;
  text: string;
  link?: string;
  media: PostMedia[];
  variants: Partial<Record<SocialPlatform, string>>;
};

/** A post, as the server's `PostView`. */
export type ScheduledPost = {
  id: string;
  title?: string;
  text: string;
  link?: string;
  media: PostMedia[];
  variants: Partial<Record<SocialPlatform, string>>;
  deliveries: PostDelivery[];
  scheduledAt?: string;
  localTime?: string;
  timeZone: string;
  status: PostStatus;
  approval: ApprovalState;
  /** Scheduled, but it will not go out until its owner approves the card. */
  waitingForApproval: boolean;
  approvalUrl?: string;
  error?: string;
  updatedAt: string;
};

/** A platform, whether it is connected, and its rules. */
export type SocialAccount = {
  platform: SocialPlatform;
  label: string;
  app: string;
  connected: boolean;
  destination?: string;
  textLimit: number;
  titleLimit?: number;
  media: 'optional' | 'required' | 'video' | 'none';
  maxMedia: number;
  linkInText: boolean;
};

export type NewPost = PostContent & {
  targets: PostTarget[];
  scheduledAt?: string;
  timeZone: string;
  schedule: boolean;
};

export type PostChange = {
  content?: PostContent;
  targets?: PostTarget[];
  scheduledAt?: string;
  timeZone?: string;
  schedule?: boolean;
};

export type PostFilter = {
  from?: string;
  to?: string;
  status?: PostStatus;
};

export const CONTENT_ERROR_CODES = [
  'not_found',
  'not_available',
  'closed',
  'invalid',
  'internal',
] as const;
export type ContentErrorCode = (typeof CONTENT_ERROR_CODES)[number];

const errorBody = z.object({
  code: z.enum(CONTENT_ERROR_CODES),
  message: z.string(),
});

/** Keeps the server's code and wording; other failures keep the status error. */
async function contentErrorResponse(
  response: Response
): Promise<ResultError<ContentErrorCode | BaseFetchErrorCode>> {
  try {
    const body = errorBody.safeParse(await response.json());
    if (body.success) return body.data;
  } catch {
    // Not a content error body, such as a gateway timeout page.
  }
  return statusError(response.status);
}

const root = `${SERVER_HOSTS['cognition-service']}/content`;
const postUrl = (id: string) => `${root}/posts/${encodeURIComponent(id)}`;

function send<T extends ObjectLike>(
  url: string,
  method: string,
  body?: unknown
) {
  return fetchWithToken<T, ContentErrorCode>(url, {
    method,
    body: body === undefined ? undefined : JSON.stringify(body),
    headers:
      body === undefined ? undefined : { 'Content-Type': 'application/json' },
    errorResponseHandler: contentErrorResponse,
  });
}

function query(filter: PostFilter): string {
  const params = new URLSearchParams();
  if (filter.from) params.set('from', filter.from);
  if (filter.to) params.set('to', filter.to);
  if (filter.status) params.set('status', filter.status);
  const text = params.toString();
  return text ? `?${text}` : '';
}

export const contentClient = {
  accounts: () => send<SocialAccount[]>(`${root}/accounts`, 'GET'),
  posts: (filter: PostFilter) =>
    send<ScheduledPost[]>(`${root}/posts${query(filter)}`, 'GET'),
  create: (body: NewPost) => send<ScheduledPost>(`${root}/posts`, 'POST', body),
  edit: (id: string, change: PostChange) =>
    send<ScheduledPost>(postUrl(id), 'PATCH', change),
  cancel: (id: string) =>
    send<ScheduledPost>(`${postUrl(id)}/cancel`, 'POST', {}),
  /** `checkedPlatform`: the person checked each account whose outcome is
   * unknown and the post is not there; without it such a post is refused. */
  retry: (id: string, checkedPlatform = false) =>
    send<ScheduledPost>(`${postUrl(id)}/retry`, 'POST', { checkedPlatform }),
};
