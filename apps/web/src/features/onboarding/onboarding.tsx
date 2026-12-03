import { InviteOfferPanel } from '@app/features/gtm-invite/InviteOfferPanel';
import { LoadingBlock } from '@core/component/LoadingBlock';
import { useUserInfoQuery } from '@queries/auth/user-info';
import { useNavigate, useSearchParams } from '@solidjs/router';
import type { JSX } from 'solid-js';
import { createEffect, onMount } from 'solid-js';
import { OnboardingProvider } from './context/onboarding-context';
import { parseCheckoutReturn } from './core/checkout';
import { parseOnboardingStepParam } from './core/steps';
import { createAppOnboardingContext } from './create-app-onboarding-context';
import { OnboardingFlowView } from './views/onboarding-flow-view';
import { SignupJourneyView } from './views/signup-journey-view';

/**
 * The signed-in onboarding flow, wired to the app's services and router.
 * `next` overrides the page's own `?next`, for hosts (sign-in) whose deep
 * link arrives under another name.
 */
export function Onboarding(props: { next?: string }) {
  const context = createAppOnboardingContext();
  // Amalgament: every account arrives through the platform already named and
  // in its team, and plans, billing and the tool catalog live on the platform.
  // So onboarding is marked done (as skipped) and the person goes straight to
  // the workspace. The flow's story steps also carry upstream claims
  // (funding, certifications, provider agreements) that are not ours.
  return <SkipOnboarding context={context} next={props.next} />;
}

function SkipOnboarding(props: {
  context: ReturnType<typeof createAppOnboardingContext>;
  next?: string;
}) {
  const navigate = useNavigate();
  const [params] = useSearchParams();
  onMount(() => {
    const requested = props.next ?? params.next;
    const next =
      typeof requested === 'string' && requested.startsWith('/')
        ? requested
        : '/';
    void props.context
      .completeOnboarding({ skipped: true })
      .catch(() => undefined)
      .finally(() => navigate(next, { replace: true }));
  });
  return <LoadingBlock />;
}

/** The upstream onboarding flow; unused while onboarding is skipped. */
export function OnboardingFlow(props: { next?: string }) {
  const context = createAppOnboardingContext();
  const navigate = useNavigate();
  const userInfoQuery = useUserInfoQuery();
  // Agents never onboard, even when they open the link directly.
  createEffect(() => {
    if (userInfoQuery.data?.isAgent) navigate('/', { replace: true });
  });
  const [params, setParams] = useSearchParams();
  // Captured once. The link is removed below, and later progress must win
  // on reload instead of the original step.
  const requestedStep = parseOnboardingStepParam(params.step);
  onMount(() => {
    if (params.step === undefined) return;
    setParams({ step: undefined }, { replace: true });
  });
  return (
    <OnboardingProvider value={context}>
      <OnboardingFlowView
        next={
          props.next ??
          (typeof params.next === 'string' ? params.next : undefined)
        }
        step={requestedStep}
        checkoutReturn={parseCheckoutReturn(params)}
        onNavigate={(target) => navigate(target, { replace: true })}
        onRedirect={(url) => {
          window.location.href = url;
        }}
        onSignedOut={() => navigate('/login', { replace: true })}
        renderInviteOffer={(offer, actions) => (
          <InviteOfferPanel
            offer={offer}
            finishing={actions.finishing()}
            onStartCheckout={actions.onClaim}
            onContinueFree={actions.onContinueFree}
          />
        )}
      />
    </OnboardingProvider>
  );
}

/** The signed-out opening slides, hosted by the sign-up page. */
export function OnboardingSignup(props: {
  onGoogle: () => Promise<void>;
  onMicrosoft?: () => Promise<void>;
  onBackFromEmail: () => void;
  onSignIn: () => void;
  onAgentSignup: () => void;
  emailForm?: JSX.Element;
  showingEmail: boolean;
}) {
  return (
    <OnboardingProvider value={createAppOnboardingContext()}>
      <SignupJourneyView {...props} />
    </OnboardingProvider>
  );
}

export { clearSignupDraft } from './primitives/flow-storage';
export { OnboardingPendingView as OnboardingPending } from './views/onboarding-pending-view';
