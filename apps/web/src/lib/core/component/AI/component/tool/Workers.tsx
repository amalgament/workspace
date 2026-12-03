/**
 * Cards for the worker tools. People know a worker as an app that runs on
 * its own, so the cards say "app" and open it like one.
 */
import { globalSplitManager } from '@app/signal/splitLayout';
import Lightning from '@icon/system/regular/lightning.svg';
import { invalidateWorker } from '@queries/workers/workers';
import { Button } from '@ui/components/Button';
import { Show } from 'solid-js';
import { BaseTool } from './BaseTool';
import { createToolRenderer, type RenderContext } from './ToolRenderer';

function openWorker(workerId: string) {
  globalSplitManager()?.openWithSplit(
    { type: 'worker', id: workerId },
    { activate: true }
  );
}

function WorkerCard(props: {
  verb: string;
  name: string | undefined;
  workerId: string | undefined;
  detail: string | undefined;
  renderContext: RenderContext['renderContext'];
}) {
  return (
    <BaseTool icon={Lightning} type="call" renderContext={props.renderContext}>
      <div class="flex min-w-0 flex-1 items-center justify-between gap-3">
        <span class="truncate">
          {props.verb} <span class="text-ink">{props.name ?? 'app'}</span>
          <Show when={props.detail}>
            {(detail) => <span class="text-ink-muted"> · {detail()}</span>}
          </Show>
        </span>
        <Show when={props.workerId}>
          {(workerId) => (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => openWorker(workerId())}
            >
              Open
            </Button>
          )}
        </Show>
      </div>
    </BaseTool>
  );
}

const runStatusText: Record<string, string> = {
  running: 'running',
  succeeded: 'finished',
  failed: 'failed',
  timed_out: 'failed',
  cancelled: 'stopped',
  refused: 'stopped',
  skipped: 'stopped',
  busy: 'waiting',
};

export const createWorkerHandler = createToolRenderer({
  name: 'CreateWorker',
  handleResponse: (ctx) => invalidateWorker(ctx.tool.data.workerId),
  render: (ctx) => (
    <WorkerCard
      verb="Create app"
      name={ctx.response?.data.name ?? ctx.tool.data.name}
      workerId={ctx.response?.data.workerId}
      detail={ctx.response ? `version ${ctx.response.data.version}` : undefined}
      renderContext={ctx.renderContext}
    />
  ),
});

export const editWorkerHandler = createToolRenderer({
  name: 'EditWorker',
  handleResponse: (ctx) => invalidateWorker(ctx.tool.data.workerId),
  render: (ctx) => (
    <WorkerCard
      verb="Change app"
      name={ctx.response?.data.name}
      workerId={ctx.tool.data.workerId}
      detail={ctx.response ? `version ${ctx.response.data.version}` : undefined}
      renderContext={ctx.renderContext}
    />
  ),
});

export const readWorkerHandler = createToolRenderer({
  name: 'ReadWorker',
  render: (ctx) => (
    <WorkerCard
      verb="Read app"
      name={ctx.response?.data.name}
      workerId={ctx.tool.data.workerId}
      detail={ctx.response ? `version ${ctx.response.data.version}` : undefined}
      renderContext={ctx.renderContext}
    />
  ),
});

export const runWorkerHandler = createToolRenderer({
  name: 'RunWorker',
  render: (ctx) => (
    <WorkerCard
      verb="Run app"
      name={undefined}
      workerId={ctx.tool.data.workerId}
      detail={
        ctx.response
          ? `${runStatusText[ctx.response.data.status] ?? ctx.response.data.status} · version ${ctx.response.data.version}`
          : undefined
      }
      renderContext={ctx.renderContext}
    />
  ),
});

export const listWorkerRunsHandler = createToolRenderer({
  name: 'ListWorkerRuns',
  render: (ctx) => (
    <WorkerCard
      verb="Read runs of"
      name={undefined}
      workerId={ctx.tool.data.workerId}
      detail={undefined}
      renderContext={ctx.renderContext}
    />
  ),
});
