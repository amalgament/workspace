import { openExternalUrl } from '@core/util/url';
import ArrowSquareOutIcon from '@icon/system/regular/arrow-square-out.svg';
import CreditCardIcon from '@icon/system/regular/credit-card.svg';
import { Show } from 'solid-js';
import { IntegrationRow, SettingsButton, SettingsCard } from '../primitives';

/**
 * Billing and credits for an organization paid from the account site: one
 * card that opens this business's page there ("Account and billing") and,
 * for whoever may buy, its billing tab. Without either the card says who to
 * ask instead of linking anywhere.
 */
export function AccountBillingCard(props: {
  /** The organization's page; support seats get it too. */
  orgUrl?: string;
  /** Its billing tab; unset for a support seat. */
  billingUrl?: string;
}) {
  return (
    <SettingsCard>
      <IntegrationRow
        icon={<CreditCardIcon />}
        title="Billing and credits"
        description={
          <Show
            when={props.orgUrl || props.billingUrl}
            fallback="Billing and credits are managed in your Amalgament account. Ask your organization admin."
          >
            Billing and credits are managed in your Amalgament account.
          </Show>
        }
      >
        <div class="flex flex-wrap gap-2">
          <Show when={props.orgUrl}>
            {(url) => (
              <SettingsButton
                variant="secondary"
                size="sm"
                onClick={() => openExternalUrl(url())}
              >
                Account and billing
                <ArrowSquareOutIcon class="size-4" />
              </SettingsButton>
            )}
          </Show>
          <Show when={props.billingUrl}>
            {(url) => (
              <SettingsButton
                variant="secondary"
                size="sm"
                onClick={() => openExternalUrl(url())}
              >
                Open billing
                <ArrowSquareOutIcon class="size-4" />
              </SettingsButton>
            )}
          </Show>
        </div>
      </IntegrationRow>
    </SettingsCard>
  );
}
