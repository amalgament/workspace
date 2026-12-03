import { ViewShell, ViewSidebar } from '@app/components/view-shell';
import {
  ListHeader,
  ListHeaderSearch,
} from '@app/components/view-shell/ListHeader';
import { ListSkeleton } from '@app/components/view-shell/ListSkeleton';
import { ViewCreateButton } from '@app/components/view-shell/ViewCreateButton';
import { t } from '@app/lib/i18n';
import { fireAndForget } from '@core/util/fireAndForget';
import { ThrownResultError } from '@core/util/result';
import {
  type ScheduledPost,
  type SocialAccount,
  useCancelPostMutation,
  useConnectSocialAccountMutation,
  useCreatePostMutation,
  useEditPostMutation,
  useRetryPostMutation,
  useScheduledPostsQuery,
  useSocialAccountsQuery,
} from '@queries/content/content';
import { EmptyStatePanel, Tabs } from '@ui';
import { createSignal, For, Match, Show, Switch } from 'solid-js';
import { ContentEmptyState } from '../components/content-empty-state';
import { ContentSidebar, viewLabel } from '../components/content-sidebar';
import { PostCalendar } from '../components/post-calendar';
import { type ComposerSave, PostComposer } from '../components/post-composer';
import { PostRow } from '../components/post-row';
import {
  CALENDAR_LAYOUTS,
  type CalendarLayout,
  calendarEntries,
  type PostsView,
  postsForView,
  searchPosts,
} from '../core/posts';

/** The composer's subject: a new post or one by id. */
type Open = { kind: 'new' } | { kind: 'post'; id: string };

const LAYOUT_LABELS: Record<CalendarLayout, () => string> = {
  month: () => t('content.month'),
  week: () => t('content.week'),
  list: () => t('content.list'),
};

/** The viewer's own zone, which new times are picked in. */
function viewerTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone;
}

/**
 * The Content app on desktop: the sidebar of views and channels, a header with
 * the view's name, its calendar layout, New post and search, the posts as a
 * calendar or a list, and the composer as the detail pane.
 */
export function ContentView() {
  const posts = useScheduledPostsQuery();
  const accounts = useSocialAccountsQuery();
  const create = useCreatePostMutation();
  const edit = useEditPostMutation();
  const cancel = useCancelPostMutation();
  const retry = useRetryPostMutation();
  const connect = useConnectSocialAccountMutation();

  const [view, setView] = createSignal<PostsView>('calendar');
  const [layout, setLayout] = createSignal<CalendarLayout>('month');
  const [search, setSearch] = createSignal('');
  const [open, setOpen] = createSignal<Open>();
  const [channelsOpen, setChannelsOpen] = createSignal(true);
  const [saveError, setSaveError] = createSignal<string>();

  const loadedPosts = (): readonly ScheduledPost[] =>
    posts.isPending ? [] : (posts.data ?? []);
  const loadedAccounts = (): readonly SocialAccount[] =>
    accounts.isPending ? [] : (accounts.data ?? []);
  const shown = () =>
    searchPosts(postsForView(loadedPosts(), view()), search());
  const openPost = () => {
    const current = open();
    if (current?.kind !== 'post') return undefined;
    return loadedPosts().find((post) => post.id === current.id);
  };
  const pending = () =>
    create.isPending || edit.isPending || cancel.isPending || retry.isPending;

  const newPost = () => {
    setSaveError(undefined);
    setOpen({ kind: 'new' });
  };
  const openById = (id: string) => {
    setSaveError(undefined);
    setOpen({ kind: 'post', id });
  };

  const saved = {
    onSuccess: (post: ScheduledPost) => setOpen({ kind: 'post', id: post.id }),
    onError: (error: Error) => setSaveError(saveErrorMessage(error)),
  };

  const save = (input: ComposerSave) => {
    setSaveError(undefined);
    const current = openPost();
    if (current) {
      edit.mutate(
        {
          id: current.id,
          change: {
            content: input.content,
            targets: input.targets,
            scheduledAt: input.scheduledAt,
            timeZone: viewerTimeZone(),
            schedule: input.schedule,
          },
        },
        saved
      );
      return;
    }
    create.mutate(
      {
        ...input.content,
        targets: input.targets,
        scheduledAt: input.scheduledAt,
        timeZone: viewerTimeZone(),
        schedule: input.schedule,
      },
      saved
    );
  };

  return (
    <ViewShell.Root
      class="min-h-0 flex-1"
      asidePreferenceKey="content"
      resizable
      aside={{ preserveDuringResize: false }}
      main={{ preferredWidth: 480 }}
      detail={{
        width: 480,
        initialWidth: 'auto',
        min: 380,
        max: 800,
        whenNarrow: 'replace',
      }}
      detailOpen={open() !== undefined}
    >
      <ViewShell.Aside>
        <ContentSidebar
          view={view()}
          onViewChange={setView}
          accounts={loadedAccounts()}
          onNewPost={newPost}
          onConnect={(account) =>
            connect.mutate({ app: account.app, label: account.label })
          }
          channelsOpen={channelsOpen()}
          onChannelsOpenChange={setChannelsOpen}
        />
      </ViewShell.Aside>
      <ViewShell.Main>
        <ListHeader
          title={
            <div class="flex min-w-0 items-center gap-3">
              <ViewSidebar.Title caret={false}>
                {viewLabel(view())}
              </ViewSidebar.Title>
              <Show when={view() === 'calendar'}>
                <Tabs
                  aria-label={t('content.layout')}
                  size="md"
                  class="shrink-0"
                  options={CALENDAR_LAYOUTS.map((value) => ({
                    value,
                    label: LAYOUT_LABELS[value](),
                  }))}
                  value={layout()}
                  onChange={(value) => setLayout(value as CalendarLayout)}
                />
              </Show>
            </div>
          }
        >
          <ViewCreateButton
            aria-label={t('content.newPost')}
            onClick={newPost}
          />
          <ListHeaderSearch
            label={t('content.search')}
            placeholder={t('content.search')}
            value={search()}
            onValueChange={setSearch}
            registerFocus={() => {}}
          />
        </ListHeader>
        <ViewShell.Content class="flex flex-col">
          <Switch>
            <Match when={posts.isPending}>
              <ListSkeleton.Root label={t('content.title')} class="px-2 py-2">
                <For each={[0, 1, 2, 3, 4]}>
                  {() => (
                    <ListSkeleton.Row class="h-12">
                      <ListSkeleton.Bar class="w-2/3" />
                    </ListSkeleton.Row>
                  )}
                </For>
              </ListSkeleton.Root>
            </Match>
            <Match when={posts.isError && !posts.data}>
              <EmptyStatePanel
                centered
                title={t('content.loadFailed')}
                primaryAction={{
                  label: t('content.retry'),
                  onClick: () =>
                    fireAndForget(posts.refetch(), 'content.posts'),
                }}
              />
            </Match>
            <Match when={loadedPosts().length === 0}>
              <ContentEmptyState onNewPost={newPost} />
            </Match>
            <Match when={view() === 'calendar' && layout() !== 'list'}>
              <PostCalendar
                layout={layout() === 'week' ? 'week' : 'month'}
                entries={calendarEntries(shown())}
                selectedId={openPost()?.id}
                onOpen={openById}
              />
            </Match>
            <Match when={shown().length === 0}>
              <EmptyStatePanel
                centered
                title={t('content.emptyViewTitle')}
                description={t('content.emptyViewDescription')}
              />
            </Match>
            <Match when={true}>
              <ul class="flex min-h-0 flex-1 flex-col gap-px overflow-y-auto px-2 py-2">
                <For each={shown()}>
                  {(post) => (
                    <PostRow
                      post={post}
                      accounts={loadedAccounts()}
                      selected={openPost()?.id === post.id}
                      onOpen={openById}
                    />
                  )}
                </For>
              </ul>
            </Match>
          </Switch>
        </ViewShell.Content>
      </ViewShell.Main>
      <ViewShell.Detail class="border-l border-edge-muted">
        <Show when={open()} keyed>
          {(subject) => (
            <PostComposer
              post={subject.kind === 'post' ? openPost() : undefined}
              accounts={loadedAccounts()}
              timeZone={viewerTimeZone()}
              pending={pending()}
              error={saveError()}
              onSave={save}
              onCancelPost={() => {
                const post = openPost();
                if (!post) return;
                cancel.mutate({ id: post.id }, saved);
              }}
              onRetry={(checked) => {
                const post = openPost();
                if (!post) return;
                retry.mutate({ id: post.id, checkedPlatform: checked }, saved);
              }}
              onClose={() => setOpen(undefined)}
            />
          )}
        </Show>
      </ViewShell.Detail>
    </ViewShell.Root>
  );
}

/** The server's own words for a refused save, else a general line. */
function saveErrorMessage(error: Error): string {
  if (error instanceof ThrownResultError && error.message) return error.message;
  return t('content.saveFailed');
}
