import WebhookIcon from '@phosphor/webhooks-logo.svg';
import type { NamedTool } from '@service-cognition/generated/tools/tool';
import { createSignal, For, Show } from 'solid-js';
import { BaseTool } from './BaseTool';
import { Tool } from './Tool';
import { createToolRenderer } from './ToolRenderer';

type ListedWebhook = NamedTool<
  'ListDatabaseWebhooks',
  'response'
>['data']['webhooks'][number];

/** The AI hands out a link to the Webhooks window; the URL itself is made there, for the person only. */
const createDatabaseWebhookHandler = createToolRenderer({
  name: 'CreateDatabaseWebhook',
  render: (ctx) => {
    const [isExpanded, setIsExpanded] = createSignal(false);
    return (
      <BaseTool
        icon={WebhookIcon}
        renderContext={ctx.renderContext}
        type="call"
        response={
          ctx.response && isExpanded() ? (
            <p class="whitespace-pre-wrap px-3 py-2 text-xs text-ink-muted">
              {ctx.response.data.instructions}
            </p>
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">Set up a webhook</span>
          <Show when={ctx.response?.data.setupLink}>
            {(link) => (
              <a
                class="shrink-0 text-xs text-accent hover:underline"
                href={link()}
              >
                Open webhooks
              </a>
            )}
          </Show>
          <Tool.ResultToggle
            expanded={isExpanded()}
            onToggle={() => setIsExpanded((expanded) => !expanded)}
            showToggle={ctx.response !== undefined}
            status={undefined}
          />
        </div>
      </BaseTool>
    );
  },
});

const listDatabaseWebhooksHandler = createToolRenderer({
  name: 'ListDatabaseWebhooks',
  render: (ctx) => {
    const [isExpanded, setIsExpanded] = createSignal(false);
    const webhooks = (): ListedWebhook[] => ctx.response?.data.webhooks ?? [];
    const statusText = () => {
      if (!ctx.response) return undefined;
      if (webhooks().length === 0) return 'No webhooks';
      if (webhooks().length === 1) return '1 webhook';
      return `${webhooks().length} webhooks`;
    };
    return (
      <BaseTool
        icon={WebhookIcon}
        renderContext={ctx.renderContext}
        type="call"
        response={
          webhooks().length && isExpanded() ? (
            <Tool.List>
              <For each={webhooks()}>
                {(webhook) => (
                  <Tool.ListItem>
                    <div class="flex min-w-0 flex-1 items-center justify-between gap-2">
                      <span class="truncate font-mono text-xs text-ink">
                        {webhook.tokenPrefix}…
                      </span>
                      <span class="shrink-0 text-xxs text-ink-muted">
                        {new Date(webhook.createdAt).toLocaleDateString()}
                      </span>
                    </div>
                  </Tool.ListItem>
                )}
              </For>
            </Tool.List>
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">List database webhooks</span>
          <Tool.ResultToggle
            expanded={isExpanded()}
            onToggle={() => setIsExpanded((expanded) => !expanded)}
            showToggle={webhooks().length > 0}
            status={statusText()}
          />
        </div>
      </BaseTool>
    );
  },
});

export const databaseWebhookToolHandlers = {
  CreateDatabaseWebhook: createDatabaseWebhookHandler,
  ListDatabaseWebhooks: listDatabaseWebhooksHandler,
};
