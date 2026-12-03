import type { AccountLimit } from '@core/constant/PaywallState';
import { openExternalUrl } from '@core/util/url';
import { Button } from '@ui';
import { Show } from 'solid-js';

/**
 * A limit explained for an organization paid from credits on the account
 * site. Offers buying credits there when credits are the limit, and never a
 * plan.
 */
export function AccountLimitView(props: {
  limit: Exclude<AccountLimit, { kind: 'none' }>;
  /** The account site's billing page; unset, no purchase link shows. */
  billingUrl?: string;
  onDismiss: () => void | Promise<void>;
}) {
  const billingUrl = () =>
    props.limit.kind === 'credits' ? props.billingUrl : undefined;
  return (
    <section class="flex w-full flex-col gap-5 p-6 sm:p-8">
      <header class="flex flex-col gap-2">
        <h2 class="text-2xl font-semibold text-ink">{props.limit.title}</h2>
        <p class="text-sm text-ink-extra-muted">{props.limit.description}</p>
      </header>
      <div class="flex flex-col gap-2 sm:flex-row sm:justify-end">
        <Button
          variant="ghost"
          class="px-3 py-1.5"
          onClick={() => props.onDismiss()}
        >
          Dismiss
        </Button>
        <Show when={billingUrl()}>
          {(url) => (
            <Button
              variant="primary"
              class="px-3 py-1.5"
              onClick={async () => {
                openExternalUrl(url());
                await props.onDismiss();
              }}
            >
              Open billing
            </Button>
          )}
        </Show>
      </div>
    </section>
  );
}
