import { useIsAuthenticated } from '@core/auth';
import { LoadingBlock } from '@core/component/LoadingBlock';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import {
  useDecideHeldActionMutation,
  useHeldActionQuery,
} from '@queries/agents/held-action';
import { useNavigate } from '@solidjs/router';
import { Button } from '@ui';
import { createEffect, Match, on, Show, Switch } from 'solid-js';

/**
 * Held calls that run the moment the person approves them: a routine's
 * email or event has no agent to ask again. Everything else runs on the
 * caller's next identical try.
 */
const RUNS_ON_APPROVAL = new Set([
  'SendConfirmedEmail',
  'CreateConfirmedCalendarEvent',
]);

/**
 * Held calls that run at a set time once approved: a scheduled social post
 * (`content_scheduler`) goes out at its time, not when it is approved.
 */
const RUNS_AT_ITS_TIME = new Set(['ScheduledSocialPost']);

/** When an approved call runs. */
function whenItRuns(tool: string): string {
  if (RUNS_AT_ITS_TIME.has(tool)) {
    return 'It goes out once, for exactly what is shown, at its scheduled time after you approve it.';
  }
  if (RUNS_ON_APPROVAL.has(tool)) {
    return 'It runs once, for exactly what is shown, as soon as you approve it.';
  }
  return 'It runs once, for exactly what is shown, after you approve and it is asked again.';
}

/** What happens next, once approved. */
function approvedNote(tool: string): string {
  if (RUNS_AT_ITS_TIME.has(tool)) return 'Approved. It goes out at its time.';
  if (RUNS_ON_APPROVAL.has(tool)) return 'Approved. It is going out now.';
  return 'Approved. It runs on its next try.';
}

/** The exact call, as the person approves it. */
function details(action: { arguments: unknown }): string {
  return JSON.stringify(action.arguments, null, 2);
}

/**
 * Where a person approves or declines an action an agent, routine or app
 * asked to run, such as a delete or an email: signed in as themselves, they
 * see exactly what runs and decide. The caller can only send them here; it
 * never approves.
 */
export function HeldApprovalPage(props: { id: string }) {
  const navigate = useNavigate();
  const isAuthenticated = useIsAuthenticated();
  createEffect(
    on(isAuthenticated, (authenticated) => {
      if (authenticated !== false) return;
      setPostLoginRedirect(window.location.href);
      navigate('/login', { replace: true });
    })
  );
  return (
    <Show when={isAuthenticated() === true} fallback={<LoadingBlock />}>
      <Decide id={props.id} />
    </Show>
  );
}

function Decide(props: { id: string }) {
  const held = useHeldActionQuery(() => props.id);
  const decide = useDecideHeldActionMutation(() => props.id);
  const answer = (approve: boolean) =>
    fireAndForget(decide.mutateAsync(approve), 'held-approval');
  return (
    <Switch>
      <Match when={held.isPending}>
        <LoadingBlock />
      </Match>
      <Match when={held.isError}>
        <Notice
          title="Nothing to approve"
          body="This approval does not exist or is not yours. Ask the agent for a new link."
        />
      </Match>
      <Match when={held.data}>
        {(action) => (
          <div class="size-full flex items-center justify-center p-8">
            <div class="flex max-w-md flex-col gap-4">
              <h1 class="text-lg font-medium text-ink">
                {action().requester ?? 'A connected agent'} asks to run this
              </h1>
              <p class="text-sm text-ink">{action().summary}</p>
              <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-all rounded bg-panel p-2 text-xs text-ink-muted">
                {details(action())}
              </pre>
              <p class="text-xs text-ink-muted">
                {whenItRuns(action().tool)} It expires at{' '}
                {new Date(action().expiresAt).toLocaleString()}.
              </p>
              <Switch>
                <Match when={action().status === 'pending'}>
                  <Show when={decide.isError}>
                    <p class="text-sm text-ink-muted">
                      It could not be decided. It may have expired; ask the
                      agent again.
                    </p>
                  </Show>
                  <div class="flex gap-2">
                    <Button
                      disabled={decide.isPending}
                      onClick={() => answer(true)}
                    >
                      Approve
                    </Button>
                    <Button
                      variant="secondary"
                      disabled={decide.isPending}
                      onClick={() => answer(false)}
                    >
                      Decline
                    </Button>
                  </div>
                </Match>
                <Match when={action().status === 'approved'}>
                  <p class="text-sm text-ink">{approvedNote(action().tool)}</p>
                </Match>
                <Match when={action().status === 'declined'}>
                  <p class="text-sm text-ink">Declined. Nothing ran.</p>
                </Match>
                <Match when={action().status === 'used'}>
                  <p class="text-sm text-ink">This already ran.</p>
                </Match>
                <Match when={action().status === 'expired'}>
                  <p class="text-sm text-ink">
                    This approval expired. Nothing ran.
                  </p>
                </Match>
              </Switch>
            </div>
          </div>
        )}
      </Match>
    </Switch>
  );
}

function Notice(props: { title: string; body: string }) {
  return (
    <div class="size-full flex items-center justify-center p-8">
      <div class="flex max-w-sm flex-col items-center gap-3 text-center">
        <h1 class="text-lg font-medium text-ink">{props.title}</h1>
        <p class="text-sm text-ink-muted">{props.body}</p>
      </div>
    </div>
  );
}
