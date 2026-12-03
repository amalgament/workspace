import { ViewShell, ViewSidebar } from '@app/components/view-shell';
import { ListHeader } from '@app/components/view-shell/ListHeader';
import { t } from '@app/lib/i18n';
import { HeaderActionGroup } from '@components/app/HeaderActionGroup';
import { useSplitLayout } from '@components/app/split-layout/layout';
import { toast } from '@core/component/Toast/Toast';
import { fileTypeToBlockName } from '@core/constant/allBlocks';
import { debouncedDependent } from '@core/util/debounce';
import { fireAndForget } from '@core/util/fireAndForget';
import EmptyStateProspectingGraphic from '@design/empty-state-prospecting.svg';
import PlusIcon from '@icon/system/regular/plus.svg';
import { useQueryAccount } from '@queries/auth/use-query-account';
import { queryReadyGate } from '@queries/gate';
import {
  type NewProspectList,
  type ProspectingCrmRequest,
  type ProspectingRunReport,
  type ProspectList,
  useCreateProspectListMutation,
  useExportProspectListMutation,
  useFindProspectEmailsMutation,
  useProspectingEstimateQuery,
  useProspectingLimitsQuery,
  useProspectingStatusQuery,
  useProspectListsQuery,
  useProspectRowsQuery,
  useProspectRunsQuery,
  useRefreshProspectListMutation,
  useSendProspectsToCrmMutation,
} from '@queries/prospecting/prospecting';
import { useCurrentTeamQuery } from '@queries/team/teams';
import { Button, ButtonGroup, EmptyStatePanel } from '@ui';
import { createSignal, Match, Show, Switch } from 'solid-js';
import { createStore } from 'solid-js/store';
import { match } from 'ts-pattern';
import { v7 } from 'uuid';
import { CrmDialog } from '../components/crm-dialog';
import { ListsSkeleton } from '../components/lists-skeleton';
import { crmNotice, type Notice, runNotice } from '../components/notices';
import {
  type ProspectingPage,
  ProspectingSidebar,
} from '../components/prospecting-sidebar';
import { ProspectsTable } from '../components/prospects-table';
import { LimitsPanel, RunHistory } from '../components/run-history';
import { RunNotice } from '../components/run-notice';
import { RunPanel } from '../components/run-panel';
import { prospectingFailure } from '../core/errors';
import {
  type DraftProblem,
  draftToRequest,
  draftToSearch,
  EMPTY_DRAFT,
  type NewListDraft,
  newestFirst,
  type SearchKind,
} from '../core/lists';
import { isDefinitiveFailure, runKey } from '../core/run-ids';
import { createPendingRuns } from '../primitives/pending-runs';
import { pipelineChoices, useTeamPipelinesQuery } from '../queries/pipelines';

const PROSPECTING_ASIDE_PREFERENCE = 'prospecting';

function failureMessage(error: unknown): string {
  return match(prospectingFailure(error))
    .with({ kind: 'invalid' }, (failure) => failure.message)
    .with({ kind: 'not_available' }, () => t('prospecting.notAvailable'))
    .with({ kind: 'not_billable' }, () => t('prospecting.notBillable'))
    .with({ kind: 'running' }, () => t('prospecting.runRunning'))
    .with({ kind: 'other' }, () => t('prospecting.failed'))
    .exhaustive();
}

/** The Prospecting app: the built-in shell of CRM, Email and Tasks. */
export function ProspectingView() {
  const status = useProspectingStatusQuery();
  const available = () =>
    queryReadyGate(status) ? status.data.available : false;

  return (
    <Switch>
      <Match when={status.isPending}>
        <ListsSkeleton />
      </Match>
      <Match when={!queryReadyGate(status)}>
        <EmptyStatePanel
          centered
          graphic={EmptyStateProspectingGraphic}
          title={t('prospecting.loadFailed')}
          primaryAction={{
            label: t('prospecting.retry'),
            onClick: () => fireAndForget(status.refetch(), 'prospecting'),
          }}
        />
      </Match>
      <Match when={!available()}>
        <EmptyStatePanel
          centered
          graphic={EmptyStateProspectingGraphic}
          title={t('prospecting.title')}
          description={t('prospecting.notAvailable')}
        />
      </Match>
      <Match when={available()}>
        <ProspectingWorkspace />
      </Match>
    </Switch>
  );
}

function ProspectingWorkspace() {
  const lists = useProspectListsQuery(() => true);
  const team = useCurrentTeamQuery();
  const teamId = () =>
    queryReadyGate(team) ? (team.data?.team.id ?? undefined) : undefined;
  const pipelines = useTeamPipelinesQuery(teamId);
  const create = useCreateProspectListMutation();
  const refresh = useRefreshProspectListMutation();
  const emails = useFindProspectEmailsMutation();
  const crm = useSendProspectsToCrmMutation();
  const exportCsv = useExportProspectListMutation();
  const layout = useSplitLayout();

  const [chosen, setChosen] = createSignal<ProspectingPage>();
  const [crmOpen, setCrmOpen] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [notice, setNotice] = createSignal<Notice>();
  const [draft, setDraft] = createStore<NewListDraft>({ ...EMPTY_DRAFT });
  const [problem, setProblem] = createSignal<DraftProblem>();

  const sorted = () =>
    queryReadyGate(lists) ? newestFirst(lists.data) : ([] as ProspectList[]);
  // Until the person picks something, the newest list is open.
  const page = (): ProspectingPage | undefined => {
    const picked = chosen();
    if (picked) return picked;
    const newest = sorted()[0];
    return newest ? { kind: 'list', id: newest.id } : undefined;
  };
  const currentList = () => {
    const current = page();
    if (current?.kind !== 'list') return undefined;
    return sorted().find((list) => list.id === current.id);
  };
  const listName = (id: string) =>
    sorted().find((list) => list.id === id)?.name;

  const navigate = (next: ProspectingPage) => {
    setNotice(undefined);
    if (next.kind === 'search') {
      setDraft('kind', next.search);
      setProblem(undefined);
    }
    setChosen(next);
  };
  const newSearch = (kind: SearchKind = draft.kind) =>
    navigate({ kind: 'search', search: kind });

  const onRunsPage = () => page()?.kind === 'runs';
  const runs = useProspectRunsQuery(() => undefined, onRunsPage);
  const limits = useProspectingLimitsQuery(
    () => page()?.kind === 'search' || page()?.kind === 'limits'
  );
  const search = debouncedDependent(() => draftToSearch({ ...draft }));
  const estimate = useProspectingEstimateQuery(search);
  const rows = useProspectRowsQuery(() => currentList()?.id ?? '');

  const pipelineOptions = () => {
    if (!queryReadyGate(pipelines)) return [];
    const kind = currentList()?.kind === 'people' ? 'contact' : 'company';
    return pipelineChoices(pipelines.data, kind);
  };

  async function whileBusy<T>(work: () => Promise<T>) {
    setBusy(true);
    try {
      return await work();
    } finally {
      setBusy(false);
    }
  }

  // Each paid request keeps its run id until it gets a definitive answer,
  // across reloads, so retrying it is answered from that run instead of
  // running (and paying) again. The workspace mounts only once the account
  // is known (the status query needs it), so it is read once here.
  const pendingRuns = createPendingRuns(useQueryAccount()()?.userId);

  async function paidRun(
    key: string,
    run: (runId: string) => Promise<ProspectingRunReport>
  ) {
    const runId = pendingRuns.runId(key) ?? v7();
    pendingRuns.keep(key, runId);
    try {
      const report = await whileBusy(() => run(runId));
      pendingRuns.forget(key);
      return report;
    } catch (error) {
      if (isDefinitiveFailure(prospectingFailure(error))) {
        pendingRuns.forget(key);
      }
      throw error;
    }
  }

  async function runOnList(
    list: ProspectList,
    action: 'refresh' | 'emails',
    run: (vars: { id: string; runId: string }) => Promise<ProspectingRunReport>
  ) {
    try {
      const report = await paidRun(runKey(action, list.id), (runId) =>
        run({ id: list.id, runId })
      );
      setNotice(runNotice(report));
    } catch (error) {
      toast.failure(failureMessage(error));
    }
  }

  async function runSearch() {
    const request = draftToRequest(draft);
    if (!request.ok) {
      setProblem(request.problem);
      return;
    }
    await startRun(request.body);
  }

  async function startRun(body: NewProspectList) {
    try {
      const report = await paidRun(runKey('find', undefined, body), (runId) =>
        create.mutateAsync({ body, runId })
      );
      setDraft({ ...EMPTY_DRAFT, kind: draft.kind });
      setChosen({ kind: 'list', id: report.list.id });
      setNotice(runNotice(report));
    } catch (error) {
      toast.failure(failureMessage(error));
    }
  }

  async function sendToCrm(request: ProspectingCrmRequest): Promise<boolean> {
    const list = currentList();
    if (!list) return false;
    try {
      const sent = await whileBusy(() =>
        crm.mutateAsync({ id: list.id, request })
      );
      setCrmOpen(false);
      setNotice(crmNotice(sent));
      return true;
    } catch (error) {
      toast.failure(failureMessage(error));
      return false;
    }
  }

  async function exportList() {
    const list = currentList();
    if (!list) return;
    try {
      const { documentId } = await whileBusy(() =>
        exportCsv.mutateAsync({ id: list.id })
      );
      toast.success(t('prospecting.exported'));
      layout.insertSplit({ type: fileTypeToBlockName('csv'), id: documentId });
    } catch (error) {
      toast.failure(failureMessage(error));
    }
  }

  const title = (text: string) => (
    <ViewSidebar.Title caret={false} title={text}>
      {text}
    </ViewSidebar.Title>
  );

  const newSearchButton = () => (
    <Button variant="primary" size="md" onClick={() => newSearch()}>
      <PlusIcon class="size-4" />
      {t('prospecting.newSearch')}
    </Button>
  );

  const allRows = () =>
    queryReadyGate(rows) ? rows.data.pages.flatMap((page) => page.rows) : [];

  return (
    <ViewShell.Root
      asidePreferenceKey={PROSPECTING_ASIDE_PREFERENCE}
      main={{ min: 320 }}
    >
      <ViewShell.Aside>
        <ProspectingSidebar
          page={page()}
          lists={sorted()}
          listsLoading={lists.isPending}
          listsError={lists.isError && !queryReadyGate(lists)}
          onNavigate={navigate}
          onExport={() => fireAndForget(exportList(), 'prospecting')}
          canExport={!!currentList() && !busy()}
        />
      </ViewShell.Aside>
      <ViewShell.Main>
        <Switch>
          <Match when={page()?.kind === 'search'}>
            <ListHeader title={title(t('prospecting.newSearch'))} />
            <ViewShell.Content class="overflow-y-auto">
              <RunPanel
                draft={draft}
                problem={problem()}
                pending={create.isPending}
                pricing={{
                  estimate: queryReadyGate(estimate)
                    ? estimate.data
                    : undefined,
                  estimateFailed: estimate.isError,
                  limits: queryReadyGate(limits) ? limits.data : undefined,
                }}
                onChange={(field, value) => {
                  setDraft(field, value);
                  setProblem(undefined);
                }}
                onRun={runSearch}
              />
            </ViewShell.Content>
          </Match>
          <Match when={page()?.kind === 'runs'}>
            <ListHeader title={title(t('prospecting.runHistory'))}>
              {newSearchButton()}
            </ListHeader>
            <ViewShell.Content class="overflow-y-auto">
              <Switch>
                <Match when={runs.isPending}>
                  <ListsSkeleton />
                </Match>
                <Match when={!queryReadyGate(runs)}>
                  <p role="alert" class="px-4 py-6 text-sm text-ink-muted">
                    {t('prospecting.runsLoadFailed')}
                  </p>
                </Match>
                <Match when={queryReadyGate(runs) && runs.data}>
                  {(data) => (
                    <RunHistory
                      runs={data()}
                      listName={listName}
                      onOpenList={(id) => navigate({ kind: 'list', id })}
                    />
                  )}
                </Match>
              </Switch>
            </ViewShell.Content>
          </Match>
          <Match when={page()?.kind === 'limits'}>
            <ListHeader title={title(t('prospecting.limitsTitle'))} />
            <ViewShell.Content class="overflow-y-auto">
              <Show when={queryReadyGate(limits) && limits.data}>
                {(data) => <LimitsPanel limits={data()} />}
              </Show>
            </ViewShell.Content>
          </Match>
          <Match when={currentList()}>
            {(list) => (
              <>
                <ListHeader title={title(list().name)}>
                  <HeaderActionGroup
                    label={t('prospecting.listActions', { name: list().name })}
                    size="md"
                  >
                    <ButtonGroup.Button
                      variant="ghost"
                      disabled={busy()}
                      onClick={() =>
                        fireAndForget(
                          runOnList(list(), 'refresh', refresh.mutateAsync),
                          'prospecting'
                        )
                      }
                    >
                      {t('prospecting.refresh')}
                    </ButtonGroup.Button>
                    <Show when={list().kind === 'people'}>
                      <ButtonGroup.Button
                        variant="ghost"
                        disabled={busy()}
                        onClick={() =>
                          fireAndForget(
                            runOnList(list(), 'emails', emails.mutateAsync),
                            'prospecting'
                          )
                        }
                      >
                        {t('prospecting.findEmails')}
                      </ButtonGroup.Button>
                    </Show>
                    <ButtonGroup.Button
                      variant="ghost"
                      disabled={busy()}
                      onClick={() => setCrmOpen(true)}
                    >
                      {t('prospecting.sendToCrm')}
                    </ButtonGroup.Button>
                    <ButtonGroup.Button
                      variant="ghost"
                      onClick={() =>
                        layout.insertSplit({
                          type: 'database',
                          id: list().databaseId,
                        })
                      }
                    >
                      {t('prospecting.openDatabase')}
                    </ButtonGroup.Button>
                  </HeaderActionGroup>
                  {newSearchButton()}
                </ListHeader>
                <Show when={notice()}>
                  {(current) => (
                    <div class="px-4 pb-3">
                      <RunNotice
                        summary={current().summary}
                        detail={current().detail}
                        onDismiss={() => setNotice(undefined)}
                      />
                    </div>
                  )}
                </Show>
                <ViewShell.Content class="overflow-auto">
                  <Switch>
                    <Match when={rows.isPending}>
                      <ListsSkeleton />
                    </Match>
                    <Match when={!queryReadyGate(rows)}>
                      <p role="alert" class="px-4 py-6 text-sm text-ink-muted">
                        {t('prospecting.rowsLoadFailed')}
                      </p>
                    </Match>
                    <Match when={allRows().length === 0}>
                      <p class="px-4 py-6 text-sm text-ink-muted">
                        {t('prospecting.listEmpty')}
                      </p>
                    </Match>
                    <Match when={true}>
                      <ProspectsTable kind={list().kind} rows={allRows()} />
                      <Show when={rows.hasNextPage}>
                        <div class="flex justify-center p-4">
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={rows.isFetchingNextPage}
                            onClick={() =>
                              fireAndForget(rows.fetchNextPage(), 'prospecting')
                            }
                          >
                            {t('prospecting.loadMore')}
                          </Button>
                        </div>
                      </Show>
                    </Match>
                  </Switch>
                </ViewShell.Content>
                <CrmDialog
                  listName={crmOpen() ? list().name : undefined}
                  pipelines={pipelineOptions()}
                  existingOnly={list().kind === 'people'}
                  pending={crm.isPending}
                  onSend={sendToCrm}
                  onClose={() => setCrmOpen(false)}
                />
              </>
            )}
          </Match>
          <Match when={lists.isPending}>
            <ListsSkeleton />
          </Match>
          <Match when={true}>
            <EmptyStatePanel
              centered
              graphic={EmptyStateProspectingGraphic}
              title={t('prospecting.emptyStateTitle')}
              description={t('prospecting.emptyStateBody')}
              primaryAction={{
                label: t('prospecting.newList'),
                onClick: () => newSearch('people'),
              }}
            />
          </Match>
        </Switch>
      </ViewShell.Main>
    </ViewShell.Root>
  );
}
