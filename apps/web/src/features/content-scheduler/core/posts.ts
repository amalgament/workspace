import type {
  PostStatus,
  ScheduledPost,
  SocialAccount,
} from '@service-cognition/content';

/** The sidebar's views over the person's posts. */
export const CONTENT_VIEWS = [
  'calendar',
  'queue',
  'drafts',
  'posted',
  'failed',
] as const;
export type PostsView = (typeof CONTENT_VIEWS)[number];

/** How the Calendar view lays posts out. */
export const CALENDAR_LAYOUTS = ['month', 'week', 'list'] as const;
export type CalendarLayout = (typeof CALENDAR_LAYOUTS)[number];

const VIEW_STATUSES: Record<
  Exclude<PostsView, 'calendar'>,
  readonly PostStatus[]
> = {
  queue: ['scheduled', 'posting'],
  drafts: ['draft'],
  posted: ['posted'],
  failed: ['failed'],
};

/** The posts a view shows, earliest first (posts without a time last). */
export function postsForView(
  posts: readonly ScheduledPost[],
  view: PostsView
): ScheduledPost[] {
  const shown =
    view === 'calendar'
      ? posts.filter((post) => post.status !== 'canceled')
      : posts.filter((post) => VIEW_STATUSES[view].includes(post.status));
  return [...shown].sort(byTime);
}

function byTime(a: ScheduledPost, b: ScheduledPost): number {
  if (a.scheduledAt === b.scheduledAt) return a.id.localeCompare(b.id);
  if (!a.scheduledAt) return 1;
  if (!b.scheduledAt) return -1;
  return a.scheduledAt.localeCompare(b.scheduledAt);
}

/** Posts whose title or text contains every word of `query`. */
export function searchPosts(
  posts: readonly ScheduledPost[],
  query: string
): ScheduledPost[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (words.length === 0) return [...posts];
  return posts.filter((post) => {
    const haystack = `${post.title ?? ''} ${post.text}`.toLowerCase();
    return words.every((word) => haystack.includes(word));
  });
}

/** The characters `text` takes on a platform, its link included when the platform puts links in the text. */
export function textLength(
  account: Pick<SocialAccount, 'linkInText'>,
  text: string,
  link: string | undefined
): number {
  const length = [...text].length;
  if (!account.linkInText || !link) return length;
  return length + 1 + [...link].length;
}

/** A document id from an id or an app link (`/app/md/<id>`, `/app/<type>/<id>`). */
export function documentIdFrom(value: string): string | undefined {
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  const fromLink = trimmed.match(/\/app\/[a-z-]+\/([0-9a-zA-Z-]+)/);
  return fromLink?.[1] ?? trimmed;
}

/** A calendar entry for a post with a time. */
export type PostCalendarEntry = {
  id: string;
  title: string;
  start: string;
  status: PostStatus;
  waitingForApproval: boolean;
};

/** One calendar entry per post that has a time. */
export function calendarEntries(
  posts: readonly ScheduledPost[]
): PostCalendarEntry[] {
  return posts.flatMap((post) =>
    post.scheduledAt
      ? [
          {
            id: post.id,
            title: post.title || post.text || '',
            start: post.scheduledAt,
            status: post.status,
            waitingForApproval: post.waitingForApproval,
          },
        ]
      : []
  );
}
