import { queryClient } from '@app/lib/queries/client';
import { dashboardsKeys } from '@app/lib/queries/storage/keys';
import ChartBar from '@icon/system/regular/chart-bar.svg';
import { createSignal } from 'solid-js';
import { BaseTool } from './BaseTool';
import { Tool } from './Tool';
import { createToolRenderer, type RenderContext } from './ToolRenderer';

function DashboardResult(props: {
  label: string;
  summary?: string;
  result: unknown;
  renderContext: RenderContext['renderContext'];
}) {
  const [expanded, setExpanded] = createSignal(false);
  return (
    <BaseTool
      icon={ChartBar}
      renderContext={props.renderContext}
      type="call"
      response={
        expanded() && props.result !== undefined ? (
          <pre class="max-h-72 overflow-auto whitespace-pre-wrap break-words p-3 text-xs">
            {JSON.stringify(props.result, null, 2)}
          </pre>
        ) : undefined
      }
    >
      <div class="flex min-w-0 flex-1 items-center justify-between gap-3">
        <span class="min-w-0 truncate">{props.label}</span>
        <Tool.ResultToggle
          expanded={expanded()}
          onToggle={() => setExpanded(!expanded())}
          showToggle={props.result !== undefined}
          status={props.summary}
        />
      </div>
    </BaseTool>
  );
}

/** A dashboard the agent changed is read again where it is open. */
async function refreshDashboard(id: string) {
  await Promise.all([
    queryClient.invalidateQueries({
      queryKey: dashboardsKeys.detail(id).queryKey,
    }),
    queryClient.invalidateQueries({ queryKey: dashboardsKeys.list.queryKey }),
  ]);
}

export const createDashboardHandler = createToolRenderer({
  name: 'CreateDashboard',
  handleResponse: async (ctx) => {
    await refreshDashboard(ctx.tool.data.id);
  },
  render: (ctx) => (
    <DashboardResult
      label={ctx.response ? 'Created dashboard' : 'Create dashboard'}
      summary={ctx.response?.data.name ?? ctx.tool.data.name}
      result={ctx.response?.data}
      renderContext={ctx.renderContext}
    />
  ),
});

export const updateDashboardHandler = createToolRenderer({
  name: 'UpdateDashboard',
  handleResponse: async (ctx) => {
    await refreshDashboard(ctx.tool.data.id);
  },
  render: (ctx) => (
    <DashboardResult
      label={ctx.response ? 'Updated dashboard' : 'Update dashboard'}
      summary={ctx.response?.data.name}
      result={ctx.response?.data}
      renderContext={ctx.renderContext}
    />
  ),
});

export const readDashboardHandler = createToolRenderer({
  name: 'ReadDashboard',
  render: (ctx) => (
    <DashboardResult
      label="Read dashboard"
      summary={ctx.response?.data.name}
      result={ctx.response?.data}
      renderContext={ctx.renderContext}
    />
  ),
});

export const listDashboardsHandler = createToolRenderer({
  name: 'ListDashboards',
  render: (ctx) => (
    <DashboardResult
      label="Read dashboards"
      summary={
        ctx.response
          ? `${ctx.response.data.dashboards.length} dashboards`
          : undefined
      }
      result={ctx.response?.data}
      renderContext={ctx.renderContext}
    />
  ),
});
