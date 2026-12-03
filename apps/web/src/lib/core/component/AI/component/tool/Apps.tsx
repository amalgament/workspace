/** Cards for the apps tools: what the AI built or changed, and a way to open it. */
import { globalSplitManager } from '@app/signal/splitLayout';
import SquaresFour from '@icon/system/regular/squares-four.svg';
import { invalidateApp } from '@queries/storage/apps';
import { Button } from '@ui/components/Button';
import { Show } from 'solid-js';
import { BaseTool } from './BaseTool';
import { createToolRenderer, type RenderContext } from './ToolRenderer';

function openApp(appId: string) {
  globalSplitManager()?.openWithSplit(
    { type: 'app', id: appId },
    { activate: true }
  );
}

function AppCard(props: {
  verb: string;
  name: string | undefined;
  appId: string | undefined;
  version: number | undefined;
  renderContext: RenderContext['renderContext'];
}) {
  return (
    <BaseTool
      icon={SquaresFour}
      type="call"
      renderContext={props.renderContext}
    >
      <div class="flex min-w-0 flex-1 items-center justify-between gap-3">
        <span class="truncate">
          {props.verb} <span class="text-ink">{props.name ?? 'app'}</span>
          <Show when={props.version}>
            {(version) => (
              <span class="text-ink-muted"> · version {version()}</span>
            )}
          </Show>
        </span>
        <Show when={props.appId}>
          {(appId) => (
            <Button variant="ghost" size="sm" onClick={() => openApp(appId())}>
              Open
            </Button>
          )}
        </Show>
      </div>
    </BaseTool>
  );
}

export const createAppHandler = createToolRenderer({
  name: 'CreateApp',
  handleResponse: (ctx) => invalidateApp(ctx.tool.data.appId),
  render: (ctx) => (
    <AppCard
      verb="Create app"
      name={ctx.response?.data.name ?? ctx.tool.data.name}
      appId={ctx.response?.data.appId}
      version={ctx.response?.data.version}
      renderContext={ctx.renderContext}
    />
  ),
});

export const editAppHandler = createToolRenderer({
  name: 'EditApp',
  handleResponse: (ctx) => invalidateApp(ctx.tool.data.appId),
  render: (ctx) => (
    <AppCard
      verb="Change app"
      name={ctx.response?.data.name}
      appId={ctx.tool.data.appId}
      version={ctx.response?.data.version}
      renderContext={ctx.renderContext}
    />
  ),
});

export const readAppHandler = createToolRenderer({
  name: 'ReadApp',
  render: (ctx) => (
    <AppCard
      verb="Read app"
      name={ctx.response?.data.name}
      appId={ctx.tool.data.appId}
      version={ctx.response?.data.version}
      renderContext={ctx.renderContext}
    />
  ),
});
