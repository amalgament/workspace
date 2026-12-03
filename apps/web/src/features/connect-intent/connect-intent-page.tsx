import { tokenInstructionsFor } from '@app/features/token-connect/instructions';
import { TokenConnectDialog } from '@app/features/token-connect/token-connect-dialog';
import { useIsAuthenticated } from '@core/auth';
import { LoadingBlock } from '@core/component/LoadingBlock';
import { PipedreamConnectorIcon } from '@core/pipedream/ConnectorIcon';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import {
  connectPipedreamApp,
  connectPipedreamAppWithToken,
} from '@queries/pipedream-connectors';
import type {
  ConnectIntent,
  ConnectionPurpose,
} from '@service-cognition/client';
import { cognitionApiServiceClient } from '@service-cognition/client';
import { useNavigate } from '@solidjs/router';
import { Button } from '@ui';
import {
  createEffect,
  createResource,
  createSignal,
  For,
  Match,
  on,
  Show,
  Switch,
} from 'solid-js';

const PURPOSES: { value: ConnectionPurpose; label: string; detail: string }[] =
  [
    {
      value: 'one_time_import',
      label: 'Connect once to import',
      detail:
        'Brings your data in, then disconnects automatically when the import is done.',
    },
    {
      value: 'keep',
      label: 'Keep connected',
      detail: 'Stays connected so the workspace can keep using it.',
    },
  ];

type Phase = 'choose' | 'connecting' | 'connected' | 'closed' | 'failed';

/**
 * Where a person finishes a connect an agent started: signed in as
 * themselves, they see the app and the purpose (and may change it), and only
 * their click starts the app's own approval. A link that is not theirs, or
 * has expired, connects nothing.
 */
export function ConnectIntentPage(props: { intentId: string }) {
  const navigate = useNavigate();
  const isAuthenticated = useIsAuthenticated();

  createEffect(
    on(isAuthenticated, (authenticated) => {
      if (authenticated !== false) return;
      setPostLoginRedirect(window.location.href);
      navigate('/login', { replace: true });
    })
  );

  const [intent] = createResource(
    () => (isAuthenticated() === true ? props.intentId : undefined),
    async (id) => {
      const result = await cognitionApiServiceClient.readConnectionIntent(id);
      return result.isOk() ? result.value : null;
    }
  );

  return (
    <Switch fallback={<LoadingBlock />}>
      <Match when={isAuthenticated() !== true || intent.loading}>
        <LoadingBlock />
      </Match>
      <Match when={intent() === null || intent()?.open === false}>
        <Notice
          title="This link can't be used"
          body="It has expired, was already used, or belongs to someone else. Ask the agent for a new link."
        />
      </Match>
      <Match when={intent()}>
        {(open) => <ConnectChoice intent={open()} />}
      </Match>
    </Switch>
  );
}

function ConnectChoice(props: { intent: ConnectIntent }) {
  const [purpose, setPurpose] = createSignal<ConnectionPurpose>(
    props.intent.purpose
  );
  const [phase, setPhase] = createSignal<Phase>('choose');
  // Apps that connect with a pasted token (DNS providers among them) open the
  // token form here instead of the app's own sign-in page.
  const tokenInstructions = () => tokenInstructionsFor(props.intent.appSlug);
  const [tokenOpen, setTokenOpen] = createSignal(false);

  const connectWithToken = async (token: string, account?: string) => {
    const confirmed = await cognitionApiServiceClient.confirmConnectionIntent(
      props.intent.id,
      purpose()
    );
    if (confirmed.isErr())
      return 'This link has expired. Ask the agent for a new one.';
    const failed = await connectPipedreamAppWithToken({
      appSlug: props.intent.appSlug,
      serverName: tokenInstructions()?.name ?? props.intent.appSlug,
      token,
      providerAccount: account,
      purpose: purpose(),
    });
    if (!failed) setPhase('connected');
    return failed;
  };

  const connect = async () => {
    if (tokenInstructions()) {
      setTokenOpen(true);
      return;
    }
    setPhase('connecting');
    const confirmed = await cognitionApiServiceClient.confirmConnectionIntent(
      props.intent.id,
      purpose()
    );
    if (confirmed.isErr()) {
      setPhase('failed');
      return;
    }
    try {
      const outcome = await connectPipedreamApp({
        appSlug: props.intent.appSlug,
        intent: props.intent.id,
      });
      setPhase(outcome === 'connected' ? 'connected' : 'closed');
    } catch {
      setPhase('failed');
    }
  };

  return (
    <div class="size-full flex items-center justify-center p-8">
      <div class="flex w-full max-w-md flex-col gap-5">
        <div class="flex items-center gap-3">
          <PipedreamConnectorIcon
            appSlug={props.intent.appSlug}
            class="size-8"
          />
          <h1 class="text-lg font-medium text-ink">
            Connect {tokenInstructions()?.name ?? props.intent.appSlug}
          </h1>
        </div>
        <Switch>
          <Match when={phase() === 'connected'}>
            <p class="text-sm text-ink">
              Connected. You can close this tab and go back to the agent.
            </p>
          </Match>
          <Match when={phase() === 'closed'}>
            <p class="text-sm text-ink-muted">
              Nothing was connected. Try again when you're ready.
            </p>
            <Button onClick={() => setPhase('choose')}>Try again</Button>
          </Match>
          <Match when={phase() === 'failed'}>
            <p class="text-sm text-ink-muted">
              Something went wrong, so nothing was connected. Ask the agent for
              a new link if this one has expired.
            </p>
            <Button onClick={() => setPhase('choose')}>Try again</Button>
          </Match>
          <Match when={phase() === 'choose' || phase() === 'connecting'}>
            <p class="text-sm text-ink-muted">
              {tokenInstructions()
                ? "An agent asked to connect this app for you. Next you'll make a token in the app and paste it here. Nothing is connected until you do."
                : "An agent asked to connect this app for you. You'll approve access on the app's own page next. Nothing is connected until you do."}
            </p>
            <fieldset class="flex flex-col gap-2">
              <legend class="mb-1 text-sm font-medium text-ink">
                How long should it stay connected?
              </legend>
              <For each={PURPOSES}>
                {(option) => (
                  <label class="flex cursor-pointer items-start gap-2 rounded-md border border-edge-muted p-3">
                    <input
                      type="radio"
                      name="purpose"
                      value={option.value}
                      checked={purpose() === option.value}
                      onChange={() => setPurpose(option.value)}
                      class="mt-1"
                    />
                    <span class="flex flex-col">
                      <span class="text-sm text-ink">{option.label}</span>
                      <span class="text-xs text-ink-muted">
                        {option.detail}
                      </span>
                    </span>
                  </label>
                )}
              </For>
            </fieldset>
            <Button
              disabled={phase() === 'connecting'}
              onClick={() => fireAndForget(connect(), 'connect-intent')}
            >
              {phase() === 'connecting' ? 'Connecting…' : 'Connect'}
            </Button>
          </Match>
        </Switch>
        <Show when={tokenInstructions()}>
          {(instructions) => (
            <TokenConnectDialog
              instructions={instructions()}
              open={tokenOpen()}
              onOpenChange={setTokenOpen}
              onConnect={(input) =>
                connectWithToken(input.token, input.account)
              }
            />
          )}
        </Show>
      </div>
    </div>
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
