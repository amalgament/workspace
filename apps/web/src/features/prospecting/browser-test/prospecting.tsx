/**
 * The Prospecting app's screens in the real view shell, over synthetic
 * lists, rows, runs and limits (no service is called). `?page=` picks
 * list, people, search, runs, limits or empty.
 */
import '@app/index.css';
import { ViewShell, ViewSidebar } from '@app/components/view-shell';
import { ListHeader } from '@app/components/view-shell/ListHeader';
import { AnalyticsContextProvider } from '@app/lib/analytics/analytics-context';
import { PosthogProvider } from '@app/lib/analytics/posthog';
import { HeaderActionGroup } from '@components/app/HeaderActionGroup';
import { SidebarPrefsProvider } from '@components/app/sidebar-next/use-sidebar-prefs';
import { SplitPanelControllerProvider } from '@components/app/split-panel';
import EmptyStateProspectingGraphic from '@design/empty-state-prospecting.svg';
import PlusIcon from '@icon/system/regular/plus.svg';
import type {
  ProspectingRun,
  ProspectList,
  ProspectRow,
} from '@queries/prospecting/prospecting';
import { Button, ButtonGroup, EmptyStatePanel } from '@ui';
import { Match, Switch } from 'solid-js';
import { createStore } from 'solid-js/store';
import { render } from 'solid-js/web';
import {
  type ProspectingPage,
  ProspectingSidebar,
} from '../components/prospecting-sidebar';
import { ProspectsTable } from '../components/prospects-table';
import { LimitsPanel, RunHistory } from '../components/run-history';
import { RunNotice } from '../components/run-notice';
import { RunPanel } from '../components/run-panel';
import { EMPTY_DRAFT, type NewListDraft } from '../core/lists';

const recipe = { kind: 'local_businesses', query: { search: 'dentists' } };
const LISTS: ProspectList[] = [
  {
    id: 'l1',
    teamId: 't',
    name: 'Denver dentists',
    kind: 'companies',
    databaseId: 'd1',
    rows: 6,
    recipe,
    createdAt: '2026-11-27T15:00:00Z',
    refreshedAt: '2026-11-27T15:00:00Z',
  },
  {
    id: 'l2',
    teamId: 't',
    name: 'Practice owners',
    kind: 'people',
    databaseId: 'd2',
    rows: 4,
    recipe,
    createdAt: '2026-11-26T15:00:00Z',
    refreshedAt: '2026-11-26T15:00:00Z',
  },
];
const COMPANIES: ProspectRow[] = [
  ['Summit Smiles', 'summit-smiles.example', 'Dentists', 'Denver, CO'],
  ['Riverbend Dental', 'riverbend-dental.example', 'Dentists', 'Denver, CO'],
  ['Highlands Family Dentistry', '', 'Dentists', 'Denver, CO'],
  ['Northgate Orthodontics', 'northgate-ortho.example', 'Orthodontists', 'Denver, CO'],
  ['Parkside Dental', 'parkside-dental.example', 'Dentists', 'Denver, CO'],
  ['Lakeview Dental Care', 'lakeview-dental.example', 'Dentists', 'Denver, CO'],
].map(([name, website, industry, location], i) => ({
  rowId: `c${i}`,
  fields: {
    name,
    website: website || undefined,
    industry,
    location,
    source: 'google maps',
  },
}));
const PEOPLE: ProspectRow[] = [
  ['Ann Lee', 'Owner', 'Summit Smiles', 'ann@summit-smiles.example'],
  ['Bob Ray', 'Office Manager', 'Riverbend Dental', ''],
  ['Cy Park', 'Practice Owner', 'Parkside Dental', 'cy@parkside-dental.example'],
  ['Dee Fox', 'Owner', 'Northgate Orthodontics', ''],
].map(([name, title, company, email], i) => ({
  rowId: `p${i}`,
  fields: {
    name,
    title,
    company,
    email: email || undefined,
    location: 'Denver, US',
    source: 'icypeas',
  },
}));
const RUNS: ProspectingRun[] = [
  {
    runId: 'r3',
    listId: 'l2',
    teamId: 't',
    action: 'emails',
    status: 'done',
    added: 2,
    duplicates: 0,
    calls: 4,
    chargedMinor: 1,
    startedAt: '2026-11-27T16:10:00Z',
    finishedAt: '2026-11-27T16:10:04Z',
  },
  {
    runId: 'r2',
    listId: 'l1',
    teamId: 't',
    action: 'refresh',
    status: 'done',
    added: 1,
    duplicates: 5,
    calls: 1,
    chargedMinor: null,
    startedAt: '2026-11-27T15:30:00Z',
    finishedAt: '2026-11-27T15:30:03Z',
  },
  {
    runId: 'r1',
    listId: 'l1',
    teamId: 't',
    action: 'find',
    status: 'done',
    added: 6,
    duplicates: 0,
    calls: 1,
    stopped: 'run_limit',
    chargedMinor: 5,
    startedAt: '2026-11-27T15:00:00Z',
    finishedAt: '2026-11-27T15:00:05Z',
  },
];
const LIMITS = {
  runMicros: 2_000_000,
  dayMicros: 10_000_000,
  chargedTodayMinor: 6,
};

function Fixture() {
  const which =
    new URLSearchParams(window.location.search).get('page') ?? 'list';
  const [draft, setDraft] = createStore<NewListDraft>({
    ...EMPTY_DRAFT,
    kind: 'people',
    titles: 'Owner, Office Manager',
    locations: 'Denver, US',
    rows: '250',
    name: 'Denver practice owners',
  });
  const page = (): ProspectingPage | undefined =>
    ({
      list: { kind: 'list', id: 'l1' },
      people: { kind: 'list', id: 'l2' },
      search: { kind: 'search', search: 'people' },
      runs: { kind: 'runs' },
      limits: { kind: 'limits' },
    })[which] as ProspectingPage | undefined;
  const list = () =>
    LISTS.find((l) => l.id === (which === 'people' ? 'l2' : 'l1'))!;
  const title = (text: string) => (
    <ViewSidebar.Title caret={false}>{text}</ViewSidebar.Title>
  );
  const newSearch = () => (
    <Button variant="primary" size="md">
      <PlusIcon class="size-4" />
      New search
    </Button>
  );
  return (
    <ViewShell.Root
      asidePreferenceKey="prospecting-fixture"
      main={{ min: 320 }}
    >
      <ViewShell.Aside>
        <ProspectingSidebar
          page={page()}
          lists={which === 'empty' ? [] : LISTS}
          listsLoading={false}
          listsError={false}
          onNavigate={() => {}}
          onExport={() => {}}
          canExport={which === 'list' || which === 'people'}
        />
      </ViewShell.Aside>
      <ViewShell.Main>
        <Switch>
          <Match when={which === 'search'}>
            <ListHeader title={title('New search')} />
            <ViewShell.Content class="overflow-y-auto">
              <RunPanel
                draft={draft}
                problem={undefined}
                pending={false}
                pricing={{
                  estimate: {
                    rows: 250,
                    calls: 3,
                    maxMicros: 95_000,
                    capped: false,
                  },
                  estimateFailed: false,
                  limits: LIMITS,
                }}
                onChange={(field, value) => setDraft(field, value)}
                onRun={async () => {}}
              />
            </ViewShell.Content>
          </Match>
          <Match when={which === 'runs'}>
            <ListHeader title={title('Run history')}>{newSearch()}</ListHeader>
            <ViewShell.Content class="overflow-y-auto">
              <RunHistory
                runs={RUNS}
                listName={(id) => LISTS.find((l) => l.id === id)?.name}
                onOpenList={() => {}}
              />
            </ViewShell.Content>
          </Match>
          <Match when={which === 'limits'}>
            <ListHeader title={title('Spending limits')} />
            <ViewShell.Content>
              <LimitsPanel limits={LIMITS} />
            </ViewShell.Content>
          </Match>
          <Match when={which === 'empty'}>
            <EmptyStatePanel
              centered
              graphic={EmptyStateProspectingGraphic}
              title="Find your next customers."
              description="Describe who you sell to and build a list of people and companies to reach."
              primaryAction={{ label: 'New list', onClick: () => {} }}
            />
          </Match>
          <Match when={true}>
            <ListHeader title={title(list().name)}>
              <HeaderActionGroup label="List actions" size="md">
                <ButtonGroup.Button variant="ghost">Refresh</ButtonGroup.Button>
                <ButtonGroup.Button variant="ghost">
                  Send to CRM
                </ButtonGroup.Button>
                <ButtonGroup.Button variant="ghost">
                  Open as database
                </ButtonGroup.Button>
              </HeaderActionGroup>
              {newSearch()}
            </ListHeader>
            <div class="px-4 pb-3">
              <RunNotice
                summary="Added 6 rows"
                detail="Stopped at this run's research limit."
                onDismiss={() => {}}
              />
            </div>
            <ViewShell.Content class="overflow-auto">
              <ProspectsTable
                kind={list().kind}
                rows={which === 'people' ? PEOPLE : COMPANIES}
              />
            </ViewShell.Content>
          </Match>
        </Switch>
      </ViewShell.Main>
    </ViewShell.Root>
  );
}

render(
  () => (
    <AnalyticsContextProvider>
      <PosthogProvider>
        <SidebarPrefsProvider>
          <SplitPanelControllerProvider
            controller={{
              canGoBack: () => false,
              goBack: () => {},
              canGoForward: () => false,
              goForward: () => {},
              canClose: () => false,
              close: () => {},
            }}
          >
            <div class="h-screen bg-page text-ink">
              <Fixture />
            </div>
          </SplitPanelControllerProvider>
        </SidebarPrefsProvider>
      </PosthogProvider>
    </AnalyticsContextProvider>
  ),
  document.getElementById('root')!
);
