import TrayArrowDown from '@icon/system/regular/tray-arrow-down.svg';
import { queryReadyGate } from '@queries/gate';
import { useWorkspaceImportReportQuery } from '@queries/import';
import { createSignal, Show } from 'solid-js';
import { match } from 'ts-pattern';
import { BaseTool } from './BaseTool';
import { Tool } from './Tool';
import {
  createToolRenderer,
  type RenderContext,
  type ToolRenderContext,
  useToolError,
} from './ToolRenderer';

/*
 * Renderers for the import-ledger tools the chat agent can call
 * (CreateImportEntity / ImportNotionPage / ImportFromNotion /
 * DeleteImportEntity / ListImportEntities).
 */

/** Human label for the item a call is about, from its source metadata. */
function itemLabel(metadata: { [k: string]: unknown }): string | undefined {
  for (const key of ['title', 'name', 'identifier']) {
    const value = metadata[key];
    if (typeof value === 'string' && value.length > 0) return value;
  }
  return undefined;
}

export const createImportEntityHandler = createToolRenderer({
  name: 'CreateImportEntity',
  render: (ctx) => (
    <BaseTool
      icon={TrayArrowDown}
      renderContext={ctx.renderContext}
      type="call"
    >
      <div class="min-w-0 flex-1 truncate">
        {ctx.tool.data.status === 'imported' ? 'Record import of' : 'Stage'}{' '}
        <span class="text-ink">
          {itemLabel(ctx.tool.data.metadata) ?? ctx.tool.data.foreignId}
        </span>
      </div>
    </BaseTool>
  ),
});

export const importNotionPageHandler = createToolRenderer({
  name: 'ImportNotionPage',
  render: (ctx) => {
    const [isExpanded, setIsExpanded] = createSignal(false);
    const hasResponse = () => ctx.response !== undefined;
    const status = () =>
      match(ctx.response?.data.outcome)
        .with('imported', () => 'Imported')
        .with(
          'already_imported',
          'already_imported_by_teammate',
          () => 'Already imported'
        )
        .with('previously_declined', () => 'Previously declined')
        .with('import_in_progress', () => 'Importing')
        .otherwise(() => undefined);

    return (
      <BaseTool
        icon={TrayArrowDown}
        renderContext={ctx.renderContext}
        type="call"
        response={
          hasResponse() && isExpanded() ? (
            <div class="rounded-md bg-panel px-3 py-2 text-xs text-ink-muted">
              {ctx.response?.data.message}
            </div>
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <div class="min-w-0 flex-1 truncate">
            Import Notion page{' '}
            <span class="text-ink">{ctx.tool.data.pageUrl}</span>
          </div>
          <Tool.ResultToggle
            expanded={isExpanded()}
            onToggle={() => setIsExpanded((expanded) => !expanded)}
            showToggle={hasResponse()}
            status={status()}
          />
        </div>
      </BaseTool>
    );
  },
});

/** Progress while the short plan call waits; the persisted review takes over. */
function WorkspaceScanProgress(props: {
  source: 'notion' | 'linear' | 'jira';
}) {
  const report = useWorkspaceImportReportQuery(() => props.source);
  return (
    <Show when={queryReadyGate(report) ? report.data.scanned : undefined}>
      {(scanned) => (
        <span class="shrink-0 text-ink-muted">
          {scanned().pages} {props.source === 'notion' ? 'pages' : 'issues'},{' '}
          {scanned().dataSources}{' '}
          {props.source === 'notion' ? 'databases' : 'projects'} found
        </span>
      )}
    </Show>
  );
}

function WorkspaceImportTool(
  ctx: ToolRenderContext<
    'ImportFromNotion' | 'ImportFromLinear' | 'ImportFromJira'
  > &
    RenderContext & { source: 'notion' | 'linear' | 'jira' }
) {
  const [isExpanded, setIsExpanded] = createSignal(false);
  const hasResponse = () => ctx.response !== undefined;
  const error = () => useToolError();
  const source = () =>
    match(ctx.source)
      .with('notion', () => 'Notion')
      .with('linear', () => 'Linear')
      .with('jira', () => 'Jira')
      .exhaustive();
  const label = () =>
    match(ctx.tool.data.action)
      .with('plan', () => `Plan a ${source()} import`)
      .with('status', () => `Check the ${source()} import`)
      .with('cancel', () => `Stop the ${source()} import`)
      .exhaustive();
  return (
    <BaseTool
      icon={TrayArrowDown}
      renderContext={ctx.renderContext}
      type="call"
      response={
        hasResponse() && isExpanded() ? (
          <div class="rounded-md bg-panel px-3 py-2 text-xs text-ink-muted">
            {ctx.response?.data.message}
          </div>
        ) : undefined
      }
    >
      <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
        <div class="min-w-0 flex-1 truncate">{label()}</div>
        <Show
          when={ctx.tool.data.action === 'plan' && !hasResponse() && !error()}
        >
          <WorkspaceScanProgress source={ctx.source} />
        </Show>
        <Tool.ResultToggle
          expanded={isExpanded()}
          onToggle={() => setIsExpanded((expanded) => !expanded)}
          showToggle={hasResponse()}
        />
      </div>
    </BaseTool>
  );
}

export const importFromNotionHandler = createToolRenderer({
  name: 'ImportFromNotion',
  render: (ctx) => <WorkspaceImportTool {...ctx} source="notion" />,
});
export const importFromLinearHandler = createToolRenderer({
  name: 'ImportFromLinear',
  render: (ctx) => <WorkspaceImportTool {...ctx} source="linear" />,
});
export const importFromJiraHandler = createToolRenderer({
  name: 'ImportFromJira',
  render: (ctx) => <WorkspaceImportTool {...ctx} source="jira" />,
});

const CRM_NAMES = {
  hubspot: 'HubSpot',
  pipedrive: 'Pipedrive',
  attio: 'Attio',
  salesforce: 'Salesforce',
  close: 'Close',
  gohighlevel: 'GoHighLevel',
} as const;

/** A reviewed CRM import: preview, plan, status or cancel. */
export const importFromCrmHandler = createToolRenderer({
  name: 'ImportFromCrm',
  render: (ctx) => {
    const [isExpanded, setIsExpanded] = createSignal(false);
    const hasResponse = () => ctx.response !== undefined;
    const name = () => CRM_NAMES[ctx.tool.data.source];
    const label = () =>
      match(ctx.tool.data.action)
        .with('preview', () => `Look at what ${name()} holds`)
        .with('plan', () => `Plan a ${name()} import`)
        .with('status', () => `Check the ${name()} import`)
        .with('cancel', () => `Stop the ${name()} import`)
        .exhaustive();
    const preview = () => ctx.response?.data.preview;
    return (
      <BaseTool
        icon={TrayArrowDown}
        renderContext={ctx.renderContext}
        type="call"
        response={
          hasResponse() && isExpanded() ? (
            <div class="rounded-md bg-panel px-3 py-2 text-xs text-ink-muted">
              <Show when={preview()}>
                {(found) => (
                  <p class="mb-1">
                    {found().contacts.found}
                    {found().contacts.more ? '+' : ''} contacts,{' '}
                    {found().deals.found}
                    {found().deals.more ? '+' : ''} deals, {found().pipelines}{' '}
                    pipelines, {found().custom_fields.length} custom fields
                  </p>
                )}
              </Show>
              {ctx.response?.data.message}
            </div>
          ) : undefined
        }
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <div class="min-w-0 flex-1 truncate">{label()}</div>
          <Tool.ResultToggle
            expanded={isExpanded()}
            onToggle={() => setIsExpanded((expanded) => !expanded)}
            showToggle={hasResponse()}
          />
        </div>
      </BaseTool>
    );
  },
});

const REVIEWED_NAMES = {
  ...CRM_NAMES,
  notion: 'Notion',
  linear: 'Linear',
  jira: 'Jira',
} as const;

/** The approval page link, only when it points at our own approval page. */
function approvalHref(link: string | null | undefined): string | undefined {
  if (!link) return undefined;
  try {
    const url = new URL(link, window.location.origin);
    if (url.origin !== window.location.origin) return undefined;
    if (!url.pathname.startsWith('/app/import-approve/')) return undefined;
    return url.pathname;
  } catch {
    return undefined;
  }
}

/** Asking the person to approve a ready plan; the link opens the page. */
export const requestImportApprovalHandler = createToolRenderer({
  name: 'RequestImportApproval',
  render: (ctx) => {
    const name = () => REVIEWED_NAMES[ctx.tool.data.source];
    const href = () => approvalHref(ctx.response?.data.link);
    return (
      <BaseTool
        icon={TrayArrowDown}
        renderContext={ctx.renderContext}
        type="call"
      >
        <div class="flex min-w-0 flex-1 items-center justify-between gap-3 overflow-hidden">
          <div class="min-w-0 flex-1 truncate">
            Ask you to approve the {name()} import
          </div>
          <Show when={href()}>
            {(path) => (
              <a class="shrink-0 text-xs text-accent underline" href={path()}>
                Review and approve
              </a>
            )}
          </Show>
        </div>
      </BaseTool>
    );
  },
});

/** Proposing a mapping of a connected app's records; the card approves it. */
export const importWithMappingHandler = createToolRenderer({
  name: 'ImportWithMapping',
  render: (ctx) => (
    <BaseTool
      icon={TrayArrowDown}
      renderContext={ctx.renderContext}
      type="call"
    >
      <div class="min-w-0 flex-1 truncate">
        {match(ctx.tool.data.action)
          .with('propose', () =>
            ctx.tool.data.app
              ? `Propose an import mapping for ${ctx.tool.data.app}`
              : 'Propose an import mapping'
          )
          .with('status', () => 'Check an import mapping')
          .with('cancel', () => 'Cancel an import mapping')
          .exhaustive()}
      </div>
    </BaseTool>
  ),
});

export const deleteImportEntityHandler = createToolRenderer({
  name: 'DeleteImportEntity',
  render: (ctx) => (
    <BaseTool
      icon={TrayArrowDown}
      renderContext={ctx.renderContext}
      type="call"
    >
      Decline an import candidate
    </BaseTool>
  ),
});

export const listImportEntitiesHandler = createToolRenderer({
  name: 'ListImportEntities',
  render: (ctx) => (
    <BaseTool
      icon={TrayArrowDown}
      renderContext={ctx.renderContext}
      type="call"
    >
      List import candidates
    </BaseTool>
  ),
});
