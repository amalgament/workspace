import { useFeatureFlag } from '@app/lib/analytics/posthog';
import { useHasPaidAccess } from '@core/auth';
import {
  amalgamentSurfaces,
  enableAiUsageBilling,
  isFeatureEnabled,
} from '@core/constant/featureFlags';
import {
  accountLimit,
  type PaywallKey,
  PaywallMessages,
} from '@core/constant/PaywallState';
import { useSettingsState } from '@core/constant/SettingsState';
import { useLicenseStatus, useUserId } from '@core/context/user';
import { fireAndForget } from '@core/util/fireAndForget';
import {
  useAiBillingSummaryQuery,
  useTrialEligibilityQuery,
} from '@queries/auth';
import { queryReadyGate } from '@queries/gate';
import { useAccountBillingUrl } from '@queries/team/account-billing';
import { useCurrentTeamQuery } from '@queries/team/teams';
import { Show } from 'solid-js';
import { getBillingState } from '../settings/core/billing-state';
import { AccountLimitView } from './components/account-limit-view';
import { PaywallView } from './components/paywall-view';

export interface PaywallProps {
  cb: () => Promise<void> | void;
  errorKey?: PaywallKey | null;
}

/** App wiring for the upgrade modal; cards and account policy are shared with Billing. */
const PaywallComponent = (props: PaywallProps) => {
  // Paid from credits on the account site: never a Macro plan, and none of
  // the plan or Stripe reads below.
  if (isFeatureEnabled(amalgamentSurfaces)) {
    return <AccountLimitPaywall {...props} />;
  }
  return <PlanPaywall {...props} />;
};

function AccountLimitPaywall(props: PaywallProps) {
  const billingUrl = useAccountBillingUrl();
  const shown = () => {
    const limit = accountLimit(props.errorKey);
    return limit.kind === 'none' ? undefined : limit;
  };
  return (
    <Show when={shown()}>
      {(limit) => (
        <AccountLimitView
          limit={limit()}
          billingUrl={billingUrl()}
          onDismiss={props.cb}
        />
      )}
    </Show>
  );
}

function PlanPaywall(props: PaywallProps) {
  const { openSettings } = useSettingsState();
  const hasPaid = useHasPaidAccess();
  const licenseStatus = useLicenseStatus();
  const userId = useUserId();
  const aiUsageBilling = useFeatureFlag(enableAiUsageBilling);
  const team = useCurrentTeamQuery();
  const summary = useAiBillingSummaryQuery();
  const trialEligibility = useTrialEligibilityQuery({
    enabled: () => !hasPaid(),
  });
  const availability = () =>
    team.isPending || summary.isPending
      ? 'loading'
      : team.isSuccess && summary.isSuccess
        ? 'ready'
        : 'error';
  const state = () => {
    const currentTeam = team.isSuccess ? team.data : undefined;
    const currentSummary = summary.isSuccess ? summary.data : undefined;
    return getBillingState({
      hasPaid: currentSummary ? currentSummary.tier !== 'free' : hasPaid(),
      canManageSubscription: team.isSuccess,
      teamRole: currentTeam
        ? currentTeam.team.owner_id === userId()
          ? 'owner'
          : 'member'
        : undefined,
      summary: currentSummary
        ? {
            tier: currentSummary.tier,
            canManageBilling: currentSummary.can_manage_billing,
          }
        : undefined,
      aiUsageEnabled: aiUsageBilling().enabled,
      pending: false,
      trialEligible:
        trialEligibility.isSuccess && queryReadyGate(trialEligibility)
          ? trialEligibility.data.eligible
          : undefined,
      trialing: licenseStatus() === 'trialing',
    });
  };

  return (
    <PaywallView
      state={state()}
      availability={availability()}
      metadata={props.errorKey ? PaywallMessages[props.errorKey] : undefined}
      onDismiss={props.cb}
      onManagePlan={async () => {
        await props.cb();
        openSettings('Billing');
      }}
      onRetry={() => {
        fireAndForget(team.refetch(), 'paywall');
        fireAndForget(summary.refetch(), 'paywall');
      }}
    />
  );
}

export default PaywallComponent;
