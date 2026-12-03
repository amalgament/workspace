import { t } from '@app/lib/i18n';
import IconLink from '@icon/system/regular/link.svg';
import { ActionDialogShell, Button, Checkbox, CopyButton } from '@ui';
import { For, Match, Show, Switch } from 'solid-js';
import { match } from 'ts-pattern';
import {
  type ActionRefusal,
  consentParts,
  type DraftProblem,
  draftProblem,
  type PublishAddress,
  type PublishBlocker,
  type PublishDraft,
  toggleInsert,
  toggleInsertColumn,
  toggleQuery,
  type UnavailableCall,
  type VisitorGaps,
  visitorGaps,
  type WritableTable,
  type WritingAction,
  writtenColumns,
} from '../core/publication';
import { consentSummary } from './publish-summary';

function problemText(problem: DraftProblem): string {
  return t('apps.publishNoColumns', {
    table: problem.table || t('apps.publishUnnamedTable'),
  });
}

/** A call visitors can't use, as the owner knows the feature. */
function featureText(call: Exclude<UnavailableCall, 'readRows'>): string {
  switch (call) {
    case 'updateRow':
      return t('apps.publishFeatureUpdateRow');
    case 'listTasks':
    case 'createTask':
      return t('apps.publishFeatureTasks');
    case 'listContacts':
      return t('apps.publishFeatureContacts');
    case 'listCompanies':
      return t('apps.publishFeatureCompanies');
    case 'showFile':
      return t('apps.publishFeatureShowFile');
    case 'download':
      return t('apps.publishFeatureDownload');
    case 'print':
      return t('apps.publishFeaturePrint');
    case 'createDocument':
      return t('apps.publishFeatureCreateDocument');
    case 'copyText':
      return t('apps.publishFeatureCopyText');
  }
}

/** What keeps the app from being published, as the owner reads it. */
function blockerText(blocker: PublishBlocker): string {
  switch (blocker) {
    case 'contacts':
      return t('apps.publishBlockContacts');
    case 'companies':
      return t('apps.publishBlockCompanies');
    case 'tasks':
      return t('apps.publishBlockTasks');
    case 'createTasks':
      return t('apps.publishBlockCreateTasks');
    case 'documents':
      return t('apps.publishBlockDocuments');
    case 'projects':
      return t('apps.publishBlockProjects');
    case 'createDocuments':
      return t('apps.publishBlockCreateDocuments');
    case 'files':
      return t('apps.publishBlockFiles');
  }
}

/** `a`, `a and b`, `a, b and c`, in the viewer's language. */
function andList(items: string[]): string {
  return new Intl.ListFormat(undefined, {
    style: 'long',
    type: 'conjunction',
  }).format(items);
}

/** Why visitors can't run an action, as the owner reads it. */
function refusalText(refusal: ActionRefusal): string {
  return match(refusal)
    .with('notDeclared', () => t('apps.publishActionNotDeclared'))
    .with('notAnAdd', () => t('apps.publishActionNotAnAdd'))
    .with('tableNotGranted', () => t('apps.publishActionTableNotGranted'))
    .with('columnNotGranted', () => t('apps.publishActionColumnNotGranted'))
    .with('writesViewer', () => t('apps.publishActionWritesViewer'))
    .exhaustive();
}

/**
 * One line per call and action visitors can't use: what it is for, the
 * exact call, and the handlers or functions it is in when the scan can tell.
 * A list reloaded with readRows has its own paragraph; queries not ticked
 * have theirs.
 */
function breakLines(gaps: VisitorGaps): string[] {
  const lines: string[] = [];
  const line = (what: string, call: string) => {
    const sites = gaps.uses.find((used) => used.call === call)?.sites ?? [];
    return sites.length > 0
      ? t('apps.publishGapUseIn', { what, call, sites: andList(sites) })
      : t('apps.publishGapUse', { what, call });
  };
  for (const call of gaps.calls) {
    if (call === 'readRows') continue;
    lines.push(line(featureText(call), `workspace.${call}`));
  }
  for (const gap of gaps.actionsNotAvailable)
    lines.push(
      line(refusalText(gap.refusal), `workspace.runAction('${gap.name}')`)
    );
  return lines;
}

/**
 * The owner's Publish card: anyone with the link can open the app, and the
 * owner picks which saved queries they see, which tables they may add rows
 * to and with which columns, with a plain summary of exactly that above the
 * button. It also says what of the app visitors won't get: parts that read
 * rows directly, other calls a published app doesn't answer, and saved
 * queries the code runs that are not ticked. Once published it shows the
 * link and a way to take it down; with no live domain it says the app is
 * offline instead of showing a link, and can still be taken down.
 */
export function AppPublishCard(props: {
  name: string;
  version: number;
  /**
   * A publication exists. Its url can be empty while the team has no live
   * domain; the app still counts as published and can be taken down.
   */
  published: boolean;
  publishedUrl?: string;
  publishedVersion?: number;
  /** Published to invited people before apps went public only. */
  publishedToInvited?: boolean;
  queryNames: string[];
  /** The current version's script, scanned for what visitors won't get. */
  js: string;
  /**
   * Versions someone other than the owner saved that publishing now puts
   * live, oldest first, with their name when they have one.
   */
  changedBy: { version: number; name?: string }[];
  hasWrites: boolean;
  /** Where a first publish puts the app, as `publishAddress` decides it. */
  publishAddress?: PublishAddress;
  /**
   * What in the version keeps it from being published at all; when any,
   * the card says why up front and Publish stays off.
   */
  blockers?: PublishBlocker[];
  /** The version's declared actions, for the columns its add fills. */
  actions?: WritingAction[];
  tables: WritableTable[];
  tablesPending: boolean;
  tablesFailed: boolean;
  draft: PublishDraft;
  busy: boolean;
  error?: string;
  /** The server refused because the team has no live domain yet. */
  needsDomain?: boolean;
  onOpenDomains?: () => void;
  confirmingUnpublish: boolean;
  onDraftChange: (draft: PublishDraft) => void;
  onPublish: () => void;
  onAskUnpublish: () => void;
  onCancelUnpublish: () => void;
  onUnpublish: () => void;
  onCopyLink: (url: string) => Promise<boolean>;
  onClose: () => void;
}) {
  const change = (patch: Partial<PublishDraft>) =>
    props.onDraftChange({ ...props.draft, ...patch });
  const problem = () => draftProblem(props.draft, props.tables);
  const gaps = () =>
    visitorGaps(
      props.js,
      props.queryNames,
      props.draft.queries,
      props.actions,
      props.draft.inserts
    );
  const breaks = () => breakLines(gaps());
  const blockers = () => props.blockers ?? [];
  const blocked = () => blockers().length > 0;
  const summary = () =>
    consentSummary(consentParts(props.draft, props.queryNames, props.tables));
  const insertOf = (table: WritableTable) =>
    props.draft.inserts.find(
      (insert) =>
        insert.databaseId === table.databaseId &&
        insert.tableId === table.tableId
    );

  return (
    <ActionDialogShell class="w-full sm:w-120">
      <ActionDialogShell.Body class="space-y-5">
        <ActionDialogShell.Header>
          <ActionDialogShell.Title>
            {t('apps.publishTitle', { name: props.name })}
          </ActionDialogShell.Title>
          <ActionDialogShell.Description>
            {t('apps.publishHint')}
          </ActionDialogShell.Description>
        </ActionDialogShell.Header>

        <Show when={props.published}>
          <section class="space-y-2" aria-label={t('apps.publishLink')}>
            <Show
              when={props.publishedUrl}
              fallback={
                <p class="text-sm text-ink" data-testid="publish-offline">
                  {t('apps.publishOffline')}
                </p>
              }
            >
              {(url) => (
                <>
                  <p class="text-[13px] font-medium">{t('apps.publishLink')}</p>
                  <div class="flex items-center gap-2">
                    <a
                      href={url()}
                      target="_blank"
                      rel="noopener noreferrer"
                      class="min-w-0 flex-1 truncate rounded-md border border-edge-muted px-2 py-1.5 text-sm text-ink"
                    >
                      {url()}
                    </a>
                    <CopyButton
                      variant="secondary"
                      size="sm"
                      aria-label={t('apps.publishCopyLink')}
                      icon={<IconLink class="size-3.5" />}
                      onClick={() => props.onCopyLink(url())}
                    >
                      {t('apps.publishCopyLink')}
                    </CopyButton>
                  </div>
                </>
              )}
            </Show>
            <Switch>
              <Match when={props.confirmingUnpublish}>
                <div class="flex flex-wrap items-center gap-2 text-sm">
                  <p class="mr-auto text-ink">{t('apps.unpublishConfirm')}</p>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => props.onCancelUnpublish()}
                  >
                    {t('apps.unpublishKeep')}
                  </Button>
                  <Button
                    variant="danger"
                    size="sm"
                    disabled={props.busy}
                    onClick={() => props.onUnpublish()}
                  >
                    {t('apps.unpublish')}
                  </Button>
                </div>
              </Match>
              <Match when={!props.confirmingUnpublish}>
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={props.busy}
                  onClick={() => props.onAskUnpublish()}
                >
                  {t('apps.unpublish')}
                </Button>
              </Match>
            </Switch>
          </section>
        </Show>

        <Show
          when={
            !props.published &&
            props.publishAddress &&
            props.publishAddress.kind !== 'loading'
          }
        >
          <section class="space-y-1 text-sm" data-testid="publish-address">
            {match(props.publishAddress ?? { kind: 'loading' as const })
              .with({ kind: 'live' }, ({ host }) => (
                <p class="text-ink">
                  {t('apps.publishAddress', {
                    address: `https://${host}/a/…`,
                  })}
                </p>
              ))
              .with({ kind: 'team' }, ({ checked }) => (
                <p class="text-ink">
                  {checked
                    ? t('apps.publishTeamAddress')
                    : t('apps.publishTeamAddressUnchecked')}
                </p>
              ))
              .with({ kind: 'none' }, () => (
                <>
                  <p class="text-ink">{t('apps.publishNoAddress')}</p>
                  <Show when={props.onOpenDomains}>
                    {(open) => (
                      <Button variant="link" size="sm" onClick={() => open()()}>
                        {t('apps.publishOpenDomains')}
                      </Button>
                    )}
                  </Show>
                </>
              ))
              .with({ kind: 'loading' }, () => null)
              .exhaustive()}
          </section>
        </Show>

        <Show when={blocked()}>
          <p
            role="alert"
            class="text-sm text-ink"
            data-testid="publish-blocked"
          >
            {t('apps.publishBlocked', {
              reasons: andList(blockers().map(blockerText)),
            })}
          </p>
        </Show>

        <Show when={props.publishedToInvited}>
          <p class="text-sm text-ink-muted">{t('apps.publishWasInvited')}</p>
        </Show>

        <Show when={!blocked()}>
          <Checkbox
            size="sm"
            class="flex text-sm"
            checked={props.draft.home ?? false}
            onChange={() => change({ home: !(props.draft.home ?? false) })}
          >
            <Checkbox.Control />
            <Checkbox.Label>{t('apps.publishAsSite')}</Checkbox.Label>
          </Checkbox>
          <Checkbox
            size="sm"
            class="flex text-sm"
            checked={props.draft.indexed ?? props.draft.home ?? false}
            onChange={() =>
              change({
                indexed: !(props.draft.indexed ?? props.draft.home ?? false),
              })
            }
          >
            <Checkbox.Control />
            <Checkbox.Label>{t('apps.publishIndexed')}</Checkbox.Label>
          </Checkbox>
        </Show>

        <section class="space-y-2">
          <p class="text-[13px] font-medium">{t('apps.publishSee')}</p>
          <Show
            when={props.queryNames.length > 0}
            fallback={
              <p class="text-sm text-ink-muted">{t('apps.publishSeeNone')}</p>
            }
          >
            <For each={props.queryNames}>
              {(name) => (
                <Checkbox
                  size="sm"
                  class="flex text-sm"
                  checked={props.draft.queries.includes(name)}
                  onChange={() =>
                    change({ queries: toggleQuery(props.draft.queries, name) })
                  }
                >
                  <Checkbox.Control />
                  <Checkbox.Label>{name}</Checkbox.Label>
                </Checkbox>
              )}
            </For>
          </Show>
        </section>

        <section class="space-y-2">
          <p class="text-[13px] font-medium">{t('apps.publishAdd')}</p>
          <Show when={!props.hasWrites}>
            <p class="text-sm text-ink-muted">{t('apps.publishAddNone')}</p>
          </Show>
          <Show when={props.tablesPending}>
            <p class="text-sm text-ink-muted">
              {t('apps.publishTablesLoading')}
            </p>
          </Show>
          <Show when={props.tablesFailed}>
            <p role="alert" class="text-sm text-failure">
              {t('apps.publishTablesFailed')}
            </p>
          </Show>
          <For each={props.tables}>
            {(table) => (
              <div class="space-y-1.5">
                <Checkbox
                  size="sm"
                  class="flex text-sm"
                  checked={!!insertOf(table)}
                  onChange={() =>
                    change({
                      inserts: toggleInsert(
                        props.draft.inserts,
                        table,
                        writtenColumns(table, props.js, props.actions)
                      ),
                    })
                  }
                >
                  <Checkbox.Control />
                  <Checkbox.Label>
                    {t('apps.publishAddRows', {
                      table: table.name || t('apps.publishUnnamedTable'),
                    })}
                  </Checkbox.Label>
                </Checkbox>
                <Show when={insertOf(table)}>
                  {(insert) => (
                    <div
                      class="space-y-1.5 pl-6"
                      role="group"
                      aria-label={t('apps.publishColumns')}
                    >
                      <p class="text-xs text-ink-muted">
                        {t('apps.publishColumns')}
                      </p>
                      <Show
                        when={table.columns.length > 0}
                        fallback={
                          <p class="text-xs text-ink-muted">
                            {t('apps.publishNoWritableColumns')}
                          </p>
                        }
                      >
                        <For each={table.columns}>
                          {(column) => (
                            <Checkbox
                              size="sm"
                              class="flex text-sm"
                              checked={insert().columns.includes(column.id)}
                              onChange={() =>
                                change({
                                  inserts: toggleInsertColumn(
                                    props.draft.inserts,
                                    table,
                                    column.id
                                  ),
                                })
                              }
                            >
                              <Checkbox.Control />
                              <Checkbox.Label>{column.name}</Checkbox.Label>
                            </Checkbox>
                          )}
                        </For>
                      </Show>
                    </div>
                  )}
                </Show>
              </div>
            )}
          </For>
        </section>

        <Show when={props.changedBy.length > 0}>
          <section class="space-y-1 text-sm text-ink" data-testid="changed-by">
            <For each={props.changedBy}>
              {(change) => (
                <p>
                  {change.name
                    ? t('apps.publishChangedBy', {
                        version: change.version,
                        name: change.name,
                      })
                    : t('apps.publishChangedByTeammate', {
                        version: change.version,
                      })}
                </p>
              )}
            </For>
          </section>
        </Show>

        <section
          class="space-y-1 text-sm text-ink-muted"
          data-testid="visitor-gaps"
        >
          <Show when={gaps().calls.includes('readRows')}>
            <p>{t('apps.publishGapReadRows')}</p>
          </Show>
          <Show when={!blocked() && breaks().length > 0}>
            <p>{t('apps.publishGapBreaks')}</p>
            <ul class="list-disc space-y-0.5 pl-5" data-testid="visitor-breaks">
              <For each={breaks()}>{(line) => <li>{line}</li>}</For>
            </ul>
          </Show>
          <Show when={gaps().queriesNotChosen.length > 0}>
            <p>
              {t('apps.publishGapQueries', {
                queries: gaps().queriesNotChosen.join(', '),
              })}
            </p>
          </Show>
        </section>

        <section class="space-y-2 rounded-lg border border-edge-muted p-3 text-sm">
          <p class="text-ink" data-testid="publish-summary">
            {summary()}
          </p>
          <p class="text-ink-muted">
            <Show
              when={
                props.publishedVersion !== undefined &&
                props.publishedVersion !== props.version
              }
              fallback={t('apps.publishVersion', { version: props.version })}
            >
              {t('apps.publishVersionBehind', {
                published: props.publishedVersion ?? props.version,
                version: props.version,
              })}
            </Show>
          </p>
        </section>

        <Show when={problem()}>
          {(current) => (
            <p class="text-sm text-ink-muted">{problemText(current())}</p>
          )}
        </Show>
        <Show when={props.error}>
          {(message) => (
            <div class="space-y-1">
              <p role="alert" class="text-sm text-failure">
                {message()}
              </p>
              <Show when={props.needsDomain && props.onOpenDomains}>
                {(open) => (
                  <Button variant="link" size="sm" onClick={() => open()()}>
                    {t('apps.publishOpenDomains')}
                  </Button>
                )}
              </Show>
            </div>
          )}
        </Show>
      </ActionDialogShell.Body>
      <ActionDialogShell.Footer>
        <Button variant="ghost" size="sm" onClick={() => props.onClose()}>
          {t('apps.publishClose')}
        </Button>
        <Button
          variant="primary"
          size="sm"
          disabled={
            props.busy || blocked() || !!problem() || props.tablesPending
          }
          onClick={() => props.onPublish()}
        >
          <Switch>
            <Match when={props.busy}>{t('apps.publishing')}</Match>
            <Match when={props.published}>{t('apps.publishUpdate')}</Match>
            <Match when={!props.published}>{t('apps.publishConfirm')}</Match>
          </Switch>
        </Button>
      </ActionDialogShell.Footer>
    </ActionDialogShell>
  );
}
