import { Login } from '@app/features/auth/auth';
import { makeEmailAuthComponents } from '@app/features/auth/EmailAuth';
import { Onboarding } from '@app/features/onboarding/onboarding';
import {
  BookingReceiptPage,
  PublicBookingPage,
} from '@app/features/scheduling/public-booking';
import { useRouteParams } from '@app/lib/split-router';
import {
  readSignInAttempt,
  signInAttemptIsRecent,
} from '@components/app/session-expired-sign-in';
import { publishLoginSuccess } from '@core/auth/login-events';
import { accountOrigin } from '@core/constant/brand';
import { Button } from '@ui';
import { lazy, onCleanup, onMount } from 'solid-js';
import {
  bookingReceiptRoute,
  connectCustomRoute,
  connectIntentRoute,
  connectMcpRoute,
  EMAIL_SIGNUP_CALLBACK_PATH,
  formRespondRoute,
  heldApprovalRoute,
  INBOX_LINK_CALLBACK_PATH,
  importApproveRoute,
  publicBookingRoute,
  taskSlugRoute,
} from './routes';
import { TaskRoute } from './TaskRoute';

export const { EmailCallback, EmailLinkCallback } = makeEmailAuthComponents({
  callbackPath: EMAIL_SIGNUP_CALLBACK_PATH,
  linkCallbackPath: INBOX_LINK_CALLBACK_PATH,
  successPath: '/',
});

/**
 * Sign-in and sign-up belong to the platform when one is configured: the
 * workspace's own pages would offer a separate login, and its sign-up flow
 * carries upstream claims. The platform hands a signed-in person back here.
 */
function leaveForAccountOrigin(options?: { automatic?: boolean }): boolean {
  const origin = accountOrigin();
  if (!origin) return false;
  // The base path lands signed-out people on /welcome by itself. Right after
  // an expired-session sign-in that came back signed out, leaving again would
  // loop between that page and the account site; /login is a person's choice.
  if (
    options?.automatic &&
    signInAttemptIsRecent(readSignInAttempt(), Date.now())
  ) {
    return false;
  }
  window.location.replace(`${origin}/`);
  return true;
}

export function LoginPage() {
  if (leaveForAccountOrigin()) return null;
  return <Login />;
}

export function SignupPage() {
  if (leaveForAccountOrigin()) return null;
  return <Login signupMode />;
}

export function WelcomePage() {
  if (leaveForAccountOrigin({ automatic: true })) return null;
  return <Login />;
}

export function OnboardingPage() {
  return <Onboarding />;
}

export function LoginPopupSuccess() {
  onMount(() => {
    publishLoginSuccess();
    window.close();
  });

  onCleanup(() => {
    window.close();
  });

  return (
    <div class="h-full overflow-y-hidden">
      <div class="relative flex flex-row items-center pt-4 h-full">
        <Button
          variant="secondary"
          onClick={() => {
            publishLoginSuccess();
            window.close();
          }}
        >
          Close
        </Button>
      </div>
    </div>
  );
}

export function TaskSlugPage() {
  const params = useRouteParams(taskSlugRoute);
  return <TaskRoute taskSlug={params.taskSlug} />;
}

export function PublicBookingRoutePage() {
  const params = useRouteParams(publicBookingRoute);
  return <PublicBookingPage profile={params.profile} slug={params.slug} />;
}

/** Forms code loads only when someone opens a respond link. */
const FormRespondPage = lazy(async () => ({
  default: (await import('@app/features/block-form/form-respond-page'))
    .FormRespondPage,
}));

export function FormRespondRoutePage() {
  const params = useRouteParams(formRespondRoute);
  return <FormRespondPage formId={params.formId} />;
}

export function BookingReceiptRoutePage() {
  const params = useRouteParams(bookingReceiptRoute);
  return <BookingReceiptPage id={params.id} />;
}

/** The MCP server page loads only when someone opens an agent's sign-in link. */
const ConnectMcpPage = lazy(async () => ({
  default: (await import('@app/features/connect-mcp/connect-mcp-page'))
    .ConnectMcpPage,
}));

export function ConnectMcpRoutePage() {
  const params = useRouteParams(connectMcpRoute);
  return <ConnectMcpPage serverName={params.serverName} />;
}

/** The connect page loads only when someone opens an agent's connect link. */
const ConnectIntentPage = lazy(async () => ({
  default: (await import('@app/features/connect-intent/connect-intent-page'))
    .ConnectIntentPage,
}));

export function ConnectIntentRoutePage() {
  const params = useRouteParams(connectIntentRoute);
  return <ConnectIntentPage intentId={params.intentId} />;
}

/** The login page loads only when someone opens a custom connection's link. */
const ConnectCustomPage = lazy(async () => ({
  default: (await import('@app/features/connect-custom/connect-custom-page'))
    .ConnectCustomPage,
}));

export function ConnectCustomRoutePage() {
  const params = useRouteParams(connectCustomRoute);
  return <ConnectCustomPage connectionId={params.connectionId} />;
}

/** The approval page loads only when someone opens an agent's approval link. */
const ImportApprovePage = lazy(async () => ({
  default: (await import('@app/features/import-approve/import-approve-page'))
    .ImportApprovePage,
}));

export function ImportApproveRoutePage() {
  const params = useRouteParams(importApproveRoute);
  return <ImportApprovePage source={params.source} />;
}

/** The held-action approval page loads only when someone opens its link. */
const HeldApprovalPage = lazy(async () => ({
  default: (await import('@app/features/held-approval/held-approval-page'))
    .HeldApprovalPage,
}));

export function HeldApprovalRoutePage() {
  const params = useRouteParams(heldApprovalRoute);
  return <HeldApprovalPage id={params.id} />;
}
