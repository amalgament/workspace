import type {
  ProspectingCrmSent,
  ProspectingRun,
  ProspectRow,
} from '@queries/prospecting/prospecting';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { createSignal } from 'solid-js';
import { createStore } from 'solid-js/store';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { EMPTY_DRAFT, type NewListDraft } from '../core/lists';
import { crmNotice } from './notices';
import { ProspectsTable } from './prospects-table';
import { LimitsPanel, RunHistory } from './run-history';
import { RunPanel, type RunPanelPricing } from './run-panel';

afterEach(cleanup);

const LIMITS = {
  runMicros: 2_000_000,
  dayMicros: 10_000_000,
  chargedTodayMinor: 125,
};

function renderPanel(pricing: RunPanelPricing, onRun = vi.fn()) {
  const [draft, setDraft] = createStore<NewListDraft>({
    ...EMPTY_DRAFT,
    kind: 'people',
  });
  render(() => (
    <RunPanel
      draft={draft}
      problem={undefined}
      pricing={pricing}
      pending={false}
      onChange={(field, value) => setDraft(field, value)}
      onRun={onRun}
    />
  ));
  return { draft, onRun };
}

describe('run panel', () => {
  it('shows the worst case and both limits before a run', () => {
    renderPanel({
      estimate: { rows: 250, calls: 3, maxMicros: 95_000, capped: false },
      estimateFailed: false,
      limits: LIMITS,
    });
    expect(screen.getByTestId('prospecting-estimate').textContent).toBe(
      'Up to $0.10 for this run'
    );
    expect(screen.getByTestId('prospecting-limits').textContent).toBe(
      'Limits: $2.00 a run, $10.00 a day. Today so far: $1.25.'
    );
  });

  it('says when the run limit caps a search, and waits for a search to price', () => {
    renderPanel({
      estimate: { rows: 500, calls: 5, maxMicros: 2_000_000, capped: true },
      estimateFailed: false,
      limits: undefined,
    });
    expect(screen.getByTestId('prospecting-estimate').textContent).toBe(
      'Up to $2.00: the run stops at its limit'
    );
    cleanup();
    renderPanel({ estimate: undefined, estimateFailed: false, limits: LIMITS });
    expect(screen.getByTestId('prospecting-estimate').textContent).toBe(
      'Describe the search to see what it may cost.'
    );
  });

  it('takes a search in plain words, switches kind, and runs on Enter', () => {
    const { draft, onRun } = renderPanel({
      estimate: undefined,
      estimateFailed: false,
      limits: LIMITS,
    });
    fireEvent.input(screen.getByLabelText(/^Job titles/), {
      target: { value: 'Owner, Office Manager' },
    });
    expect(draft.titles).toBe('Owner, Office Manager');
    fireEvent.click(screen.getByRole('radio', { name: 'Local businesses' }));
    expect(draft.kind).toBe('local_businesses');
    const search = screen.getByPlaceholderText('dentists in Denver, CO');
    fireEvent.input(search, { target: { value: 'dentists in Denver, CO' } });
    fireEvent.keyDown(search, { key: 'Enter' });
    expect(draft.search).toBe('dentists in Denver, CO');
    expect(onRun).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Run search' }));
    expect(onRun).toHaveBeenCalledTimes(2);
  });
});

const PEOPLE: ProspectRow[] = [
  {
    rowId: 'r1',
    fields: {
      name: 'Ann Lee',
      title: 'Owner',
      company: 'Acme Dental',
      location: 'Denver, US',
      source: 'icypeas',
      email: 'ann@acme.com',
    },
  },
  {
    rowId: 'r2',
    fields: { name: 'Bob Ray', title: 'Office Manager', source: 'icypeas' },
  },
];

describe('prospects table', () => {
  it('lists people by name, company, role, location, source and status', () => {
    render(() => <ProspectsTable kind="people" rows={PEOPLE} />);
    const headers = screen
      .getAllByRole('columnheader')
      .map((h) => h.textContent);
    expect(headers).toEqual([
      'Name',
      'Company',
      'Role',
      'Location',
      'Source',
      'Status',
    ]);
    const [, ann, bob] = screen.getAllByRole('row');
    expect(
      Array.from(ann.querySelectorAll('td')).map((cell) => cell.textContent)
    ).toEqual([
      'Ann Lee',
      'Acme Dental',
      'Owner',
      'Denver, US',
      'icypeas',
      'Ready',
    ]);
    expect(bob.querySelectorAll('td')[5].textContent).toBe('No email');
  });

  it('shows a company list by website and industry', () => {
    render(() => (
      <ProspectsTable
        kind="companies"
        rows={[
          {
            rowId: 'c1',
            fields: {
              name: 'Acme',
              website: 'https://acme.com',
              industry: 'Dentists',
              source: 'google maps',
            },
          },
          { rowId: 'c2', fields: { name: 'Nowhere Inc' } },
        ]}
      />
    ));
    const headers = screen
      .getAllByRole('columnheader')
      .map((h) => h.textContent);
    expect(headers.slice(1, 3)).toEqual(['Website', 'Industry']);
    const [, acme, nowhere] = screen.getAllByRole('row');
    expect(acme.querySelectorAll('td')[1].textContent).toBe('https://acme.com');
    expect(nowhere.querySelectorAll('td')[5].textContent).toBe('No website');
  });
});

const RUNS: ProspectingRun[] = [
  {
    runId: 'run2',
    listId: 'list1',
    teamId: 'team',
    action: 'refresh',
    status: 'done',
    added: 12,
    duplicates: 3,
    calls: 2,
    stopped: 'run_limit',
    chargedMinor: 200,
    startedAt: '2026-11-27T15:00:00Z',
    finishedAt: '2026-11-27T15:00:05Z',
  },
  {
    runId: 'run1',
    listId: 'gone',
    teamId: 'team',
    action: 'emails',
    status: 'done',
    added: 4,
    duplicates: 0,
    calls: 25,
    stopped: null,
    chargedMinor: null,
    startedAt: '2026-11-27T14:00:00Z',
    finishedAt: '2026-11-27T14:00:05Z',
  },
];

describe('run history', () => {
  it('shows each run, why it stopped, and what it charged', () => {
    const open = vi.fn();
    render(() => (
      <RunHistory
        runs={RUNS}
        listName={(id) => (id === 'list1' ? 'Denver dentists' : undefined)}
        onOpenList={open}
      />
    ));
    const [refresh, emails] = screen.getAllByRole('listitem');
    expect(refresh.textContent).toContain('Denver dentists');
    expect(refresh.textContent).toContain('12 added');
    expect(refresh.textContent).toContain(
      "Stopped at this run's research limit."
    );
    expect(refresh.textContent).toContain('$2.00');
    expect(emails.textContent).toContain('Settling');
    fireEvent.click(screen.getByRole('button', { name: 'Denver dentists' }));
    expect(open).toHaveBeenCalledWith('list1');
  });

  it('shows an empty history plainly', () => {
    render(() => (
      <RunHistory runs={[]} listName={() => undefined} onOpenList={vi.fn()} />
    ));
    expect(screen.getByText('No runs yet.')).toBeTruthy();
  });

  it('shows the fixed limits and what today charged', () => {
    const [limits] = createSignal(LIMITS);
    render(() => <LimitsPanel limits={limits()} />);
    expect(screen.getByTestId('prospecting-today').textContent).toBe(
      'Charged today: $1.25 of $10.00'
    );
  });
});

describe('send to CRM notice', () => {
  it('says how many were left out for do-not-contact', () => {
    const sent: ProspectingCrmSent = {
      created: 3,
      existing: 1,
      addedToPipeline: 4,
      pipelineId: 'p',
      skipped: 2,
      doNotContact: 1,
    };
    expect(crmNotice(sent)).toEqual({
      summary: 'Sent to CRM: 3 new, 1 already there',
      detail:
        '4 added to the pipeline, 2 skipped, 1 left out: marked do not contact',
    });
  });
});
