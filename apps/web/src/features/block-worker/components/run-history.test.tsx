import type { WorkerRun } from '@service-agent-harness/workers';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { RunDetail, RunHistory } from './run-history';

vi.mock('@queries/workers/workers', () => ({
  useWorkerVersionQuery: () => ({
    data: { source: 'export async function main() { return 1; }' },
    isError: false,
  }),
}));

vi.mock('@core/user/displayName', () => ({
  getDisplayName: (id: string | undefined) =>
    id === 'macro|ada@example.com' ? 'Ada Lovelace' : '',
}));

afterEach(cleanup);

function run(overrides: Partial<WorkerRun>): WorkerRun {
  return {
    id: 'r1',
    workerId: 'w1',
    version: 1,
    teamId: null,
    runAs: 'macro|ada@example.com',
    trigger: 'manual',
    routineId: null,
    profile: 'interactive',
    status: 'succeeded',
    input: { limit: 3 },
    result: { added: 3 },
    error: null,
    logs: null,
    truncated: false,
    apiCalls: 0,
    createdAt: '2026-11-13T00:00:00Z',
    finishedAt: '2026-11-13T00:00:01Z',
    durationMs: 812,
    ...overrides,
  };
}

describe('the run history', () => {
  it('shows the empty state when nothing has run', () => {
    render(() => (
      <RunHistory
        runs={[]}
        failed={false}
        selected={undefined}
        onSelect={() => {}}
      />
    ));
    expect(
      screen.getByText(
        'Nothing runs on its own yet. Tell the AI what you want done and it builds it.'
      )
    ).toBeTruthy();
  });

  it('lists who or what started each run and its result', () => {
    const onSelect = vi.fn();
    render(() => (
      <RunHistory
        runs={[
          run({}),
          run({
            id: 'r2',
            trigger: 'schedule',
            status: 'timed_out',
            durationMs: null,
          }),
          run({ id: 'r3', trigger: 'event', status: 'refused' }),
          run({ id: 'r4', trigger: 'event', status: 'busy' }),
        ]}
        failed={false}
        selected={undefined}
        onSelect={onSelect}
      />
    ));
    for (const heading of ['When', 'Started by', 'Result', 'Time taken'])
      expect(screen.getByText(heading)).toBeTruthy();
    expect(screen.getByText('Ada Lovelace')).toBeTruthy();
    expect(screen.getByText('Schedule')).toBeTruthy();
    expect(screen.getAllByText('An update')).toHaveLength(2);
    expect(screen.getByText('Finished')).toBeTruthy();
    expect(screen.getByText('Failed')).toBeTruthy();
    expect(screen.getByText('Stopped')).toBeTruthy();
    expect(screen.getByText('Waiting')).toBeTruthy();
    expect(screen.getAllByText('812 ms')).toHaveLength(3);
    fireEvent.click(screen.getByText('Ada Lovelace'));
    expect(onSelect).toHaveBeenCalledWith('r1');
  });
});

describe('a run', () => {
  it('says a waiting run will be tried again', () => {
    render(() => (
      <RunDetail
        run={run({ status: 'busy', result: null })}
        canAskAi
        onAskAi={() => {}}
        onClose={() => {}}
      />
    ));
    expect(
      screen.getByText('Waiting. It will try again shortly.')
    ).toBeTruthy();
    expect(
      screen.queryByRole('button', { name: 'Ask AI to fix this' })
    ).toBeNull();
  });

  it('shows what it received and returned when it finished', () => {
    render(() => (
      <RunDetail run={run({})} canAskAi onAskAi={() => {}} onClose={() => {}} />
    ));
    expect(screen.getByText('Version 1')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Show code' }));
    expect(screen.getByTestId('version-source').textContent).toBe(
      'export async function main() { return 1; }'
    );
    expect(screen.getByText('What it received')).toBeTruthy();
    expect(screen.getByText('What it returned')).toBeTruthy();
    expect(screen.queryByText('What went wrong')).toBeNull();
    expect(
      screen.queryByRole('button', { name: 'Ask AI to fix this' })
    ).toBeNull();
  });

  it('shows what went wrong and offers a fix when it did not finish', () => {
    const onAskAi = vi.fn();
    const failed = run({
      status: 'failed',
      error: 'rows/read refused',
      result: null,
    });
    render(() => (
      <RunDetail run={failed} canAskAi onAskAi={onAskAi} onClose={() => {}} />
    ));
    expect(screen.getByText('What went wrong')).toBeTruthy();
    expect(screen.getByText('rows/read refused')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Ask AI to fix this' }));
    expect(onAskAi).toHaveBeenCalledWith(failed);
  });
});
