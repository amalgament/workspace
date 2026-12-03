import type { WorkerRun } from '@service-agent-harness/workers';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { RunPanel } from './run-panel';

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
    input: null,
    result: null,
    error: null,
    logs: null,
    truncated: false,
    apiCalls: 0,
    createdAt: '2026-11-13T00:00:00Z',
    finishedAt: '2026-11-13T00:00:01Z',
    durationMs: 1200,
    ...overrides,
  };
}

describe('the run panel', () => {
  it('runs with nothing when no input was given', () => {
    const onRun = vi.fn();
    render(() => (
      <RunPanel
        canRun
        running={false}
        last={undefined}
        failed={false}
        onRun={onRun}
      />
    ));
    fireEvent.click(screen.getByRole('button', { name: 'Run' }));
    expect(onRun).toHaveBeenCalledWith(null);
  });

  it('passes JSON input, and refuses input that is not JSON', () => {
    const onRun = vi.fn();
    render(() => (
      <RunPanel
        canRun
        running={false}
        last={undefined}
        failed={false}
        onRun={onRun}
      />
    ));
    fireEvent.click(screen.getByRole('button', { name: 'Run with input' }));
    expect(
      screen.getByText('Optional. Anything here is passed to it for this run.')
    ).toBeTruthy();
    const box = screen.getByRole('textbox');
    fireEvent.input(box, { target: { value: 'not json' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run' }));
    expect(onRun).not.toHaveBeenCalled();
    expect(screen.getByRole('alert')).toBeTruthy();
    fireEvent.input(box, { target: { value: '{"limit": 3}' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run' }));
    expect(onRun).toHaveBeenCalledWith({ limit: 3 });
  });

  it('says how the last run went', () => {
    const { unmount } = render(() => (
      <RunPanel
        canRun
        running={false}
        last={run({})}
        failed={false}
        onRun={() => {}}
      />
    ));
    expect(screen.getByText('Finished in 1.2 s.')).toBeTruthy();
    unmount();
    render(() => (
      <RunPanel
        canRun
        running={false}
        last={run({ status: 'failed' })}
        failed={false}
        onRun={() => {}}
      />
    ));
    expect(
      screen.getByText(
        "Didn't finish. See the run history for what went wrong."
      )
    ).toBeTruthy();
  });

  it('says Running… and stays off while a run is going or not allowed', () => {
    const { unmount } = render(() => (
      <RunPanel
        canRun
        running
        last={undefined}
        failed={false}
        onRun={() => {}}
      />
    ));
    expect(screen.getByText('Running…')).toBeTruthy();
    expect(
      (screen.getByRole('button', { name: 'Run' }) as HTMLButtonElement)
        .disabled
    ).toBe(true);
    unmount();
    render(() => (
      <RunPanel
        canRun={false}
        running={false}
        last={undefined}
        failed={false}
        onRun={() => {}}
      />
    ));
    expect(
      (screen.getByRole('button', { name: 'Run' }) as HTMLButtonElement)
        .disabled
    ).toBe(true);
  });
});
