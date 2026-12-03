import { toast } from '@core/component/Toast/Toast';
import { useUserId } from '@core/context/user';
import { fireAndForget } from '@core/util/fireAndForget';
import RefreshIcon from '@icon/system/regular/arrow-clockwise.svg';
import {
  invalidateComposioLinks,
  useComposioLinksQuery,
} from '@queries/email/composio-links';
import { invalidateEmailLinks, useEmailLinksQuery } from '@queries/email/link';
import { emailClient, REFRESH_THROTTLED } from '@service-email/client';
import { ButtonGroup } from '@ui';
import { createMemo, createSignal, Show } from 'solid-js';
import { useEmailView } from '../email-view-context';

/** "5 min ago" style wording for a past sync. */
export function syncedAgo(syncedAt: string | null | undefined, now: Date) {
  if (!syncedAt) return 'Not synced yet';
  const minutes = Math.floor(
    (now.getTime() - new Date(syncedAt).getTime()) / 60_000
  );
  if (minutes < 1) return 'Synced just now';
  if (minutes < 60) return `Synced ${minutes} min ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `Synced ${hours} h ago`;
  return `Synced ${Math.floor(hours / 24)} d ago`;
}

/**
 * "Refresh now" for inboxes connected through Composio, which sync on an
 * interval instead of as mail arrives. Shown only when the inboxes in view
 * include one the user owns; the tooltip says when it last synced.
 */
export function EmailRefreshButton() {
  const { state } = useEmailView();
  const userId = useUserId();
  const composioLinks = useComposioLinksQuery();
  const emailLinks = useEmailLinksQuery();
  const [refreshing, setRefreshing] = createSignal(false);

  const inView = createMemo(() => {
    if (!composioLinks.isSuccess || !emailLinks.isSuccess) return [];
    const owned = new Set(
      emailLinks.data.links
        .filter((link) => link.macro_id === userId())
        .map((link) => link.id)
    );
    const selected = state.inboxIds;
    return composioLinks.data.links.filter(
      (link) =>
        owned.has(link.link_id) &&
        (!selected || selected.includes(link.link_id))
    );
  });

  const lastSynced = () => {
    const times = inView()
      .map((link) => link.last_synced_at)
      .filter((time): time is string => Boolean(time))
      .sort();
    return times[0];
  };

  const refresh = async () => {
    if (refreshing()) return;
    setRefreshing(true);
    try {
      const results = await Promise.all(
        inView().map((link) =>
          emailClient.refreshLink({ linkId: link.link_id })
        )
      );
      // A refusal's message is written for the user: the one-minute throttle,
      // or a daily inbox that has used today's manual syncs.
      const refusal = results
        .flatMap((result) => (result.isErr() ? result.error : []))
        .find((e) => e.code === REFRESH_THROTTLED);
      if (results.every((result) => result.isOk())) {
        toast.success('Refreshing');
      } else if (refusal) {
        toast.failure(refusal.message);
      } else {
        toast.failure('Failed to refresh');
      }
    } finally {
      setRefreshing(false);
      invalidateComposioLinks();
      invalidateEmailLinks();
    }
  };

  return (
    <Show when={inView().length > 0}>
      <ButtonGroup.Button
        aria-label="Refresh now"
        tooltip={{
          content: `Refresh now. ${syncedAgo(lastSynced(), new Date())}`,
        }}
        variant="ghost"
        size="icon-md"
        class="text-ink-muted"
        disabled={refreshing()}
        onClick={() => fireAndForget(refresh(), 'refresh-inbox')}
      >
        <RefreshIcon class="size-4" />
      </ButtonGroup.Button>
    </Show>
  );
}
