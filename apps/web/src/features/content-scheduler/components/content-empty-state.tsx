import { t } from '@app/lib/i18n';
import EmptyStateSchedulerGraphic from '@design/empty-state-scheduler.svg';
import { EmptyStatePanel } from '@ui';

/**
 * The Content app before its first post. `onNewPost` is left out where posts
 * cannot be written (phones for now).
 */
export function ContentEmptyState(props: { onNewPost?: () => void }) {
  return (
    <EmptyStatePanel
      centered
      graphic={EmptyStateSchedulerGraphic}
      title={t('content.emptyTitle')}
      description={t('content.emptyDescription')}
      primaryAction={
        props.onNewPost
          ? { label: t('content.newPost'), onClick: props.onNewPost }
          : undefined
      }
    />
  );
}
