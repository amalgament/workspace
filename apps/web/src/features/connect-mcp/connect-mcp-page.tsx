import { useIsAuthenticated } from '@core/auth';
import { LoadingBlock } from '@core/component/LoadingBlock';
import { assignOauthUrl, reserveOauthPopup } from '@core/pipedream/oauth-popup';
import { fireAndForget } from '@core/util/fireAndForget';
import { setPostLoginRedirect } from '@core/util/postLoginRedirect';
import { cognitionApiServiceClient } from '@service-cognition/client';
import type { ServerResponse } from '@service-cognition/generated/schemas';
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

type Phase = 'confirm' | 'working' | 'signing-in' | 'on' | 'failed';

/**
 * Where a person finishes an MCP server an agent added for them. The agent
 * adds it turned off; here, signed in as themselves, the person sees the
 * exact address and only their click turns it on and opens the server's
 * own sign-in. The link names the server by its display name only.
 */
export function ConnectMcpPage(props: { serverName: string }) {
  const navigate = useNavigate();
  const isAuthenticated = useIsAuthenticated();

  createEffect(
    on(isAuthenticated, (authenticated) => {
      if (authenticated !== false) return;
      setPostLoginRedirect(window.location.href);
      navigate('/login', { replace: true });
    })
  );

  const [servers] = createResource(
    () => (isAuthenticated() === true ? props.serverName : undefined),
    async (name) => {
      const result = await cognitionApiServiceClient.listMcpServers();
      if (result.isErr()) return null;
      return result.value.filter((server) => server.server_name === name);
    }
  );

  return (
    <Switch fallback={<LoadingBlock />}>
      <Match when={isAuthenticated() !== true || servers.loading}>
        <LoadingBlock />
      </Match>
      <Match when={servers() === null}>
        <Notice
          title="Your connections could not be read"
          body="Reload the page to try again."
        />
      </Match>
      <Match when={servers()?.length === 0}>
        <Notice
          title="This server isn't in your connections"
          body="It may have been removed, or the link belongs to someone else. Ask the agent to add it again."
        />
      </Match>
      <Match when={servers()}>
        {(found) => (
          <div class="size-full flex items-center justify-center p-8">
            <div class="flex w-full max-w-md flex-col gap-6">
              <For each={found()}>
                {(server) => <ServerChoice server={server} />}
              </For>
            </div>
          </div>
        )}
      </Match>
    </Switch>
  );
}

function ServerChoice(props: { server: ServerResponse }) {
  const ready = () => props.server.enabled && props.server.authenticated;
  const [phase, setPhase] = createSignal<Phase>(ready() ? 'on' : 'confirm');

  const turnOn = async () => {
    setPhase('working');
    // The popup is reserved inside the click, before anything is awaited.
    const popup = reserveOauthPopup();
    const enabled = await cognitionApiServiceClient.updateMcpServer({
      url: props.server.url,
      enabled: true,
    });
    if (enabled.isErr()) {
      popup?.close();
      setPhase('failed');
      return;
    }
    if (props.server.authenticated) {
      popup?.close();
      setPhase('on');
      return;
    }
    const started = await cognitionApiServiceClient.startMcpAuth({
      server_url: props.server.url,
      server_name: props.server.server_name,
    });
    if (started.isErr()) {
      // Turned on; this server offers no sign-in, or it could not start.
      popup?.close();
      setPhase('on');
      return;
    }
    assignOauthUrl(popup, started.value.authorization_url);
    setPhase('signing-in');
  };

  return (
    <div class="flex flex-col gap-4">
      <h1 class="text-lg font-medium text-ink">
        Connect {props.server.server_name}
      </h1>
      <div class="flex flex-col gap-1">
        <span class="text-xs text-ink-muted">Server address</span>
        <code class="break-all rounded-md border border-edge-muted p-2 text-sm text-ink">
          {props.server.url}
        </code>
      </div>
      <Switch>
        <Match when={phase() === 'on'}>
          <p class="text-sm text-ink">
            {props.server.server_name} is on. You can close this tab and go back
            to the agent.
          </p>
        </Match>
        <Match when={phase() === 'signing-in'}>
          <p class="text-sm text-ink">
            Finish signing in in the window that opened, then go back to the
            agent.
          </p>
        </Match>
        <Match when={phase() === 'failed'}>
          <p class="text-sm text-ink-muted">
            Something went wrong, so nothing was turned on. Try again.
          </p>
          <Button onClick={() => setPhase('confirm')}>Try again</Button>
        </Match>
        <Match when={phase() === 'confirm' || phase() === 'working'}>
          <p class="text-sm text-ink-muted">
            An agent added this server for you. Check the address above. Your AI
            can use it only after you turn it on and sign in.
          </p>
          <Show when={!props.server.authenticated}>
            <p class="text-xs text-ink-muted">
              You'll sign in on the server's own page next. Never paste a
              password or key anywhere else.
            </p>
          </Show>
          <Button
            disabled={phase() === 'working'}
            onClick={() => fireAndForget(turnOn(), 'connect-mcp')}
          >
            {phase() === 'working' ? 'Turning on…' : 'Turn on and sign in'}
          </Button>
        </Match>
      </Switch>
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
