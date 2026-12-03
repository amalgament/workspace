import { brand } from '@core/constant/brand';
import { openExternalUrl } from '@core/util/url';
import ArrowSquareOutIcon from '@icon/system/regular/arrow-square-out.svg';
import { Show } from 'solid-js';
import { SettingsButton, SettingsCard, SettingsRow } from '../primitives';

/**
 * The way from the workspace's Account settings to this business's page on
 * the account site (members, invitations, billing, client businesses), so
 * people need not go through Billing to find it. Shows nothing without a
 * page to open.
 */
export function AmalgamentAccountCard(props: {
  /** The organization's page on the account site. */
  orgUrl?: string;
}) {
  return (
    <Show when={props.orgUrl}>
      {(url) => (
        <SettingsCard>
          <SettingsRow
            label={`${brand().name} account`}
            description="Members, invitations, billing and client businesses."
          >
            <SettingsButton
              variant="secondary"
              size="sm"
              onClick={() => openExternalUrl(url())}
            >
              Open account
              <ArrowSquareOutIcon class="size-4" />
            </SettingsButton>
          </SettingsRow>
        </SettingsCard>
      )}
    </Show>
  );
}
