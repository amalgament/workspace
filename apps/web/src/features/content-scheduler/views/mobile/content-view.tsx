import { MobileHeader } from '@app/components/app/mobile-header/mobile-header';
import { t } from '@app/lib/i18n';
import {
  type ScheduledPost,
  useScheduledPostsQuery,
  useSocialAccountsQuery,
} from '@queries/content/content';
import { For, Match, Switch } from 'solid-js';
import { ContentEmptyState } from '../../components/content-empty-state';
import { PostRow } from '../../components/post-row';
import { postsForView } from '../../core/posts';

/**
 * The Content app on phones and tablets: the posts, earliest first. Composing
 * and the calendar are desk work for now; a post opened here shows on desktop.
 */
export function MobileContentView() {
  const posts = useScheduledPostsQuery();
  const accounts = useSocialAccountsQuery();
  const loaded = (): readonly ScheduledPost[] =>
    posts.isPending ? [] : (posts.data ?? []);

  return (
    <div class="flex size-full min-h-0 flex-col pt-(--mobile-content-inset-top)">
      <MobileHeader>
        <MobileHeader.Title label={t('content.title')} />
      </MobileHeader>
      <Switch>
        <Match when={!posts.isPending && loaded().length === 0}>
          <ContentEmptyState />
        </Match>
        <Match when={true}>
          <ul class="flex min-h-0 flex-1 flex-col gap-px overflow-y-auto px-2 py-2">
            <For each={postsForView(loaded(), 'calendar')}>
              {(post) => (
                <PostRow
                  post={post}
                  accounts={accounts.isPending ? [] : (accounts.data ?? [])}
                  selected={false}
                  onOpen={() => {}}
                />
              )}
            </For>
          </ul>
        </Match>
      </Switch>
    </div>
  );
}
