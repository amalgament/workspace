import { CollapsibleSection, ViewSidebar } from '@app/components/view-shell';
import { SidebarCreateHeader } from '@app/components/view-shell/SidebarCreateButton';
import { t } from '@app/lib/i18n';
import CalendarBlankIcon from '@icon/system/regular/calendar-blank.svg';
import CheckCircleIcon from '@icon/system/regular/check-circle.svg';
import ClockIcon from '@icon/system/regular/clock.svg';
import NotePencilIcon from '@icon/system/regular/note-pencil.svg';
import PlugIcon from '@icon/system/regular/plug.svg';
import WarningCircleIcon from '@icon/system/regular/warning-circle.svg';
import type { SocialAccount } from '@service-cognition/content';
import { type Component, For } from 'solid-js';
import { Dynamic } from 'solid-js/web';
import { CONTENT_VIEWS, type PostsView } from '../core/posts';

const VIEW_ICONS: Record<PostsView, Component<{ class?: string }>> = {
  calendar: CalendarBlankIcon,
  queue: ClockIcon,
  drafts: NotePencilIcon,
  posted: CheckCircleIcon,
  failed: WarningCircleIcon,
};

/** The name of a view, for the sidebar and the header. */
export function viewLabel(view: PostsView): string {
  return VIEW_LABELS[view]();
}

const VIEW_LABELS: Record<PostsView, () => string> = {
  calendar: () => t('content.viewCalendar'),
  queue: () => t('content.viewQueue'),
  drafts: () => t('content.viewDrafts'),
  posted: () => t('content.viewPosted'),
  failed: () => t('content.viewFailed'),
};

/**
 * The Content app's left panel: the title and New post, the views, each
 * platform with whether it is connected, and connecting one.
 */
export function ContentSidebar(props: {
  view: PostsView;
  onViewChange: (view: PostsView) => void;
  accounts: readonly SocialAccount[];
  onNewPost: () => void;
  onConnect: (account: SocialAccount) => void;
  channelsOpen: boolean;
  onChannelsOpenChange: (open: boolean) => void;
}) {
  const unconnected = () =>
    props.accounts.find((account) => !account.connected);

  return (
    <ViewSidebar.Root aria-label={t('content.navigation')} class="relative">
      <SidebarCreateHeader
        title={t('content.title')}
        label={t('content.newPost')}
        onCreate={props.onNewPost}
      />
      <ViewSidebar.Content>
        <ViewSidebar.Nav aria-label={t('content.views')}>
          <For each={CONTENT_VIEWS}>
            {(view) => (
              <ViewSidebar.Item
                active={props.view === view}
                onClick={() => props.onViewChange(view)}
              >
                <ViewSidebar.Icon>
                  <Dynamic component={VIEW_ICONS[view]} class="size-4" />
                </ViewSidebar.Icon>
                <span class="truncate">{viewLabel(view)}</span>
              </ViewSidebar.Item>
            )}
          </For>
        </ViewSidebar.Nav>
        <CollapsibleSection.Root
          open={props.channelsOpen}
          onOpenChange={props.onChannelsOpenChange}
        >
          <CollapsibleSection.Header>
            <CollapsibleSection.Trigger class="flex-1">
              <span class="min-w-0 truncate">{t('content.channels')}</span>
              <CollapsibleSection.Indicator />
            </CollapsibleSection.Trigger>
          </CollapsibleSection.Header>
          <CollapsibleSection.Content>
            <ViewSidebar.Nav aria-label={t('content.channels')}>
              <For each={props.accounts}>
                {(account) => (
                  <ViewSidebar.Item
                    onClick={() => {
                      if (!account.connected) props.onConnect(account);
                    }}
                    aria-label={`${account.label}, ${
                      account.connected
                        ? t('content.connected')
                        : t('content.connect')
                    }`}
                  >
                    <span class="flex-1 truncate">{account.label}</span>
                    <span class="shrink-0 text-xs text-ink-muted">
                      {account.connected
                        ? t('content.connected')
                        : t('content.connect')}
                    </span>
                  </ViewSidebar.Item>
                )}
              </For>
            </ViewSidebar.Nav>
          </CollapsibleSection.Content>
        </CollapsibleSection.Root>
      </ViewSidebar.Content>
      <ViewSidebar.Footer>
        <ViewSidebar.Item
          disabled={unconnected() === undefined}
          onClick={() => {
            const account = unconnected();
            if (account) props.onConnect(account);
          }}
        >
          <ViewSidebar.Icon>
            <PlugIcon class="size-4" />
          </ViewSidebar.Icon>
          <span class="truncate">{t('content.connectChannel')}</span>
        </ViewSidebar.Item>
      </ViewSidebar.Footer>
    </ViewSidebar.Root>
  );
}
