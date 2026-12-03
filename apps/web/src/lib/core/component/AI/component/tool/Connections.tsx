import CaretRight from '@icon/system/regular/caret-right.svg';
import LinkIcon from '@icon/system/regular/link.svg';
import PlugIcon from '@icon/system/regular/plug.svg';
import { createSignal, For, Match, Show, Switch } from 'solid-js';
import { BaseTool } from './BaseTool';
import { createToolRenderer } from './ToolRenderer';

const PURPOSE_LABEL: Record<'keep' | 'one_time_import', string> = {
  keep: 'kept connected',
  one_time_import: 'connected once to import',
};

/** The caller's connected apps, with each one's purpose. */
export const listConnectionsHandler = createToolRenderer({
  name: 'ListConnections',
  render: (ctx) => {
    const [expanded, setExpanded] = createSignal(false);
    const connections = () => ctx.response?.data.connections ?? [];
    return (
      <BaseTool
        icon={PlugIcon}
        renderContext={ctx.renderContext}
        type="call"
        response={
          <Show when={expanded()}>
            <ul class="space-y-1 text-xs">
              <For each={connections()}>
                {(connection) => (
                  <li>
                    <span class="font-medium">{connection.name}</span>
                    <span class="text-ink-muted">
                      {' '}
                      · {PURPOSE_LABEL[connection.purpose]}
                      {connection.enabled ? '' : ' · off'}
                    </span>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        }
      >
        <span class="flex-1">Connected apps</span>
        <Show when={ctx.response}>
          <span class="text-ink-muted text-xs">
            {connections().length === 0
              ? 'None'
              : `${connections().length} connected`}
          </span>
          <Show when={connections().length > 0}>
            <button
              type="button"
              aria-label="Show connected apps"
              aria-expanded={expanded()}
              onClick={() => setExpanded((value) => !value)}
            >
              <CaretRight
                class="size-4"
                classList={{ 'rotate-90': expanded() }}
              />
            </button>
          </Show>
        </Show>
      </BaseTool>
    );
  },
});

/** A link the user opens, signed in, to finish connecting an app. */
export const startConnectionHandler = createToolRenderer({
  name: 'StartConnection',
  render: (ctx) => (
    <BaseTool
      icon={LinkIcon}
      renderContext={ctx.renderContext}
      type="call"
      response={
        <Show when={ctx.response?.data.link}>
          {(link) => (
            <a
              class="text-xs underline"
              href={link()}
              target="_blank"
              rel="noopener noreferrer"
            >
              Open to connect {ctx.tool.data.app}
            </a>
          )}
        </Show>
      }
    >
      <span class="flex-1">Connect {ctx.tool.data.app}</span>
    </BaseTool>
  ),
});

/** A disconnect: first a confirmation, then the result. */
export const disconnectConnectionHandler = createToolRenderer({
  name: 'DisconnectConnection',
  render: (ctx) => {
    const outcome = () => ctx.response?.data;
    const disconnectedNote = () => {
      const done = outcome();
      return done?.status === 'disconnected' ? done.note : undefined;
    };
    return (
      <BaseTool
        icon={PlugIcon}
        renderContext={ctx.renderContext}
        type="call"
        response={
          <Show when={disconnectedNote()}>
            {(note) => <p class="text-xs text-ink-muted">{note()}</p>}
          </Show>
        }
      >
        <span class="flex-1">Disconnect {ctx.tool.data.app}</span>
        <Switch>
          <Match when={outcome()?.status === 'needs_confirmation'}>
            <span class="text-ink-muted text-xs">Waiting for your OK</span>
          </Match>
          <Match when={outcome()?.status === 'disconnected'}>
            <span class="text-ink-muted text-xs">Disconnected</span>
          </Match>
        </Switch>
      </BaseTool>
    );
  },
});
