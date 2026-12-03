/**
 * Cards for the tools that list what was built: apps, and the apps that run
 * on their own (workers), which people know as apps too.
 */
import Lightning from '@icon/system/regular/lightning.svg';
import SquaresFour from '@icon/system/regular/squares-four.svg';
import { createSignal, For, Show } from 'solid-js';
import { BaseTool } from './BaseTool';
import { Tool } from './Tool';
import { createToolRenderer } from './ToolRenderer';

type Listed = { id: string; name: string; access: string };

function ListedNames(props: { items: Listed[] }) {
  return (
    <Tool.List>
      <For each={props.items}>
        {(item) => (
          <Tool.ListItem>
            <span class="min-w-0 truncate text-ink">{item.name}</span>
            <span class="shrink-0 text-ink-extra-muted"> · {item.access}</span>
          </Tool.ListItem>
        )}
      </For>
    </Tool.List>
  );
}

function countText(count: number, total: number): string {
  if (count === 0) return 'No results';
  if (total > count) return `${count} of ${total}`;
  return count === 1 ? '1 app' : `${count} apps`;
}

export const listAppsHandler = createToolRenderer({
  name: 'ListApps',
  render: (ctx) => {
    const [expanded, setExpanded] = createSignal(false);
    const items = (): Listed[] =>
      (ctx.response?.data.apps ?? []).map((app) => ({
        id: app.appId,
        name: app.name,
        access: app.access,
      }));
    return (
      <BaseTool
        icon={SquaresFour}
        renderContext={ctx.renderContext}
        type="call"
        response={
          expanded() && items().length > 0 ? (
            <ListedNames items={items()} />
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">
            List apps
            <Show when={ctx.tool.data.nameContains}>
              {(text) => <> matching "{text()}"</>}
            </Show>
          </span>
          <Tool.ResultToggle
            expanded={expanded()}
            onToggle={() => setExpanded((open) => !open)}
            showToggle={items().length > 0}
            status={
              ctx.response
                ? countText(items().length, ctx.response.data.total)
                : undefined
            }
          />
        </div>
      </BaseTool>
    );
  },
});

export const listWorkersHandler = createToolRenderer({
  name: 'ListWorkers',
  render: (ctx) => {
    const [expanded, setExpanded] = createSignal(false);
    const items = (): Listed[] =>
      (ctx.response?.data.workers ?? []).map((worker) => ({
        id: worker.workerId,
        name: worker.name,
        access: worker.access,
      }));
    return (
      <BaseTool
        icon={Lightning}
        renderContext={ctx.renderContext}
        type="call"
        response={
          expanded() && items().length > 0 ? (
            <ListedNames items={items()} />
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <span class="min-w-0 truncate">
            List apps that run on their own
            <Show when={ctx.tool.data.nameContains}>
              {(text) => <> matching "{text()}"</>}
            </Show>
          </span>
          <Tool.ResultToggle
            expanded={expanded()}
            onToggle={() => setExpanded((open) => !open)}
            showToggle={items().length > 0}
            status={
              ctx.response
                ? countText(items().length, ctx.response.data.total)
                : undefined
            }
          />
        </div>
      </BaseTool>
    );
  },
});
