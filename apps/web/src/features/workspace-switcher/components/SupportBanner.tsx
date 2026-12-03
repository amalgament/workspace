import { t } from '@app/lib/i18n';

/**
 * A thin strip across the top of the app while signed in as an Amalgament
 * support seat, so nobody forgets whose workspace they are acting in.
 */
export function SupportBanner(props: { business: string | undefined }) {
  return (
    <div
      role="status"
      data-ui="support-banner"
      class="flex min-h-6 shrink-0 items-center justify-center bg-accent/15 px-4 pt-(--safe-top,0px) text-center text-xs font-medium text-ink"
    >
      <span class="truncate">
        {props.business
          ? t('workspaceSwitcher.supportBanner', { business: props.business })
          : t('workspaceSwitcher.supportBannerNoName')}
      </span>
    </div>
  );
}
