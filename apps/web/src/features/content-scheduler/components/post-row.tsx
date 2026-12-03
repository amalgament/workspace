import { formatLocale, t } from '@app/lib/i18n';
import type {
  PostStatus,
  ScheduledPost,
  SocialAccount,
} from '@service-cognition/content';
import { cn } from '@ui';
import { Show } from 'solid-js';

/** The label of a post's state, waiting for approval included. */
export function postStateLabel(post: ScheduledPost): string {
  if (post.waitingForApproval) return t('content.waitingForApproval');
  return STATUS_LABELS[post.status]();
}

const STATUS_LABELS: Record<PostStatus, () => string> = {
  draft: () => t('content.status_draft'),
  scheduled: () => t('content.status_scheduled'),
  posting: () => t('content.status_posting'),
  posted: () => t('content.status_posted'),
  failed: () => t('content.status_failed'),
  canceled: () => t('content.status_canceled'),
};

/** The time a post goes out, in the viewer's language. */
export function postTimeLabel(post: ScheduledPost): string {
  if (!post.scheduledAt) return t('content.noTime');
  return new Intl.DateTimeFormat(formatLocale(), {
    dateStyle: 'medium',
    timeStyle: 'short',
  }).format(new Date(post.scheduledAt));
}

/** One post in a list: its words, then when, where and how it stands. */
export function PostRow(props: {
  post: ScheduledPost;
  accounts: readonly SocialAccount[];
  selected: boolean;
  onOpen: (id: string) => void;
}) {
  const platforms = () =>
    props.post.deliveries
      .map(
        (delivery) =>
          props.accounts.find(
            (account) => account.platform === delivery.platform
          )?.label ?? delivery.platform
      )
      .join(', ');

  return (
    <li>
      <button
        type="button"
        class={cn(
          'flex w-full min-w-0 flex-col gap-0.5 rounded-md px-3 py-2 text-left hover:bg-hover',
          props.selected && 'bg-active'
        )}
        aria-current={props.selected ? 'true' : undefined}
        onClick={() => props.onOpen(props.post.id)}
      >
        <span class="truncate text-sm text-ink">
          {props.post.title || props.post.text || t('content.newPost')}
        </span>
        <span class="flex min-w-0 items-center gap-1.5 text-xs text-ink-muted">
          <span class="shrink-0">{postTimeLabel(props.post)}</span>
          <Show when={platforms()}>
            <span aria-hidden="true">·</span>
            <span class="truncate">{platforms()}</span>
          </Show>
          <span aria-hidden="true">·</span>
          <span
            class={cn(
              'shrink-0',
              props.post.status === 'failed' && 'text-failure',
              props.post.waitingForApproval && 'text-ink'
            )}
          >
            {postStateLabel(props.post)}
          </span>
        </span>
      </button>
    </li>
  );
}
