/** @vitest-environment jsdom */
import { BANNED_WORDS } from '@app/lib/i18n/banned-words';
import type { CodeProjectRunState } from '@service-agent-harness/code-projects';
import type { WorkerDetail } from '@service-agent-harness/workers';
import { ok } from 'neverthrow';
import { render } from 'solid-js/web';
import { afterEach, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  restore: vi.fn(),
  confirm: vi.fn(),
  invalidate: vi.fn(),
  invalidateWorker: vi.fn(),
  runStateEnabled: undefined as boolean | undefined,
  kind: 'internal_app' as 'worker' | 'internal_app',
  runState: undefined as CodeProjectRunState | undefined,
  worker: undefined as WorkerDetail | undefined,
}));

vi.mock('@queries/client', () => ({
  queryClient: { invalidateQueries: mocks.invalidate },
}));
vi.mock('@ui/components/ConfirmDialog', () => ({
  confirmDialog: mocks.confirm,
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { success: vi.fn(), alert: vi.fn() },
}));
vi.mock('@service-agent-harness/code-projects', () => ({
  codeProjectsClient: { restore: mocks.restore },
}));
vi.mock('@queries/code-projects/code-projects', () => ({
  useCodeProjectsQuery: () => ({
    data: [
      {
        id: 'project-1',
        name: 'Intake app',
        kind: mocks.kind,
        head_sha: 'current',
        default_branch: 'main',
      },
    ],
    isPending: false,
    isError: false,
    isSuccess: true,
  }),
  useCodeProjectFilesQuery: () => ({
    data: [],
    isPending: false,
    isError: false,
    isSuccess: true,
  }),
  useCodeProjectFileQuery: () => ({
    data: undefined,
    isPending: false,
    isError: false,
    isSuccess: false,
  }),
  useCodeProjectHistoryQuery: () => ({
    data: [
      {
        sha: 'current',
        branch: 'main',
        message: 'Latest version',
        created_at: '2026-11-16T00:00:00Z',
      },
      {
        sha: 'from-draft',
        branch: 'draft/abc123',
        message: 'Draft version',
        created_at: '2026-11-15T12:00:00Z',
      },
      {
        sha: 'earlier',
        branch: 'main',
        message: 'First version',
        created_at: '2026-11-15T00:00:00Z',
      },
    ],
    isPending: false,
    isError: false,
    isSuccess: true,
  }),
  useCodeProjectDraftsQuery: () => ({
    data: [],
    isPending: false,
    isError: false,
    isSuccess: true,
  }),
  useCodeProjectRunStateQuery: (
    _id: () => string | undefined,
    enabled: () => boolean
  ) => ({
    get data() {
      mocks.runStateEnabled = enabled();
      return mocks.runState;
    },
    isPending: false,
    isError: false,
    isSuccess: true,
  }),
}));
vi.mock('@queries/workers/workers', () => ({
  useWorkerQuery: () => ({
    isPending: false,
    isSuccess: true,
    isError: false,
    data: mocks.worker,
    refetch: async () => {},
  }),
  useWorkerControlsQuery: () => ({ isSuccess: true, data: { paused: false } }),
  useWorkerRunsQuery: () => ({ data: [], isError: false }),
  useWorkerVersionsQuery: () => ({ data: [], isError: false }),
  useWorkerVersionQuery: () => ({ data: undefined, isError: false }),
  useWorkerWebhookQuery: () => ({ isSuccess: true, data: null }),
  enableWorkerWebhook: vi.fn(),
  rotateWorkerWebhook: vi.fn(),
  disableWorkerWebhook: vi.fn(),
  allowWorkerVersion: vi.fn(),
  invalidateWorker: mocks.invalidateWorker,
  restoreWorkerVersion: vi.fn(),
  runWorker: vi.fn(),
}));

import { CodeProjectsPage } from './CodeProjectsPage';

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.innerHTML = '';
  vi.clearAllMocks();
  mocks.kind = 'internal_app';
  mocks.runState = undefined;
  mocks.worker = undefined;
  mocks.runStateEnabled = undefined;
});

/** Open the one project in the list, landing on its default tab. */
function openProject() {
  const root = document.createElement('div');
  document.body.appendChild(root);
  dispose = render(() => <CodeProjectsPage onAskAi={vi.fn()} />, root);
  root.querySelector<HTMLButtonElement>('li button')?.click();
  return root;
}

const tabButton = (root: HTMLElement, label: string) =>
  [...root.querySelectorAll('button')].find(
    (button) => button.textContent === label
  );

function openVersions() {
  const root = openProject();
  tabButton(root, 'Versions')?.click();
  return root;
}

/** A project that runs on its own, with what the server says about running. */
function openRunnable(state: CodeProjectRunState, worker?: WorkerDetail) {
  mocks.kind = 'worker';
  mocks.runState = state;
  mocks.worker = worker;
  return openProject();
}

function runningApp(overrides: Partial<WorkerDetail> = {}): WorkerDetail {
  return {
    id: 'w1',
    name: 'Intake app',
    ownerId: 'macro|ada@example.com',
    teamId: null,
    sharing: 'private',
    access: 'owner',
    version: 2,
    source: 'export async function main() {}',
    manifest: {
      reads: [{ databaseId: 'd1', tableIds: ['t1'], name: 'Loans' }],
      writes: [],
    },
    authorId: 'macro|ada@example.com',
    consented: true,
    approvedUnattended: true,
    webhookEnabled: false,
    note: 'Saved from its project',
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    projectId: 'project-1',
    ...overrides,
  };
}

const runButton = (root: HTMLElement) => {
  const button = [
    ...root.querySelectorAll<HTMLButtonElement>(
      '[data-testid="run-panel"] button'
    ),
  ].find((item) => item.textContent === 'Run');
  expect(button).toBeDefined();
  return button as HTMLButtonElement;
};

/** The Restore button on the version row with this message, if shown. */
function restoreButton(root: HTMLElement, message: string) {
  const row = [...root.querySelectorAll('li')].find((item) =>
    item.textContent?.includes(message)
  );
  expect(row).toBeDefined();
  return [...(row?.querySelectorAll('button') ?? [])].find(
    (button) => button.textContent === 'Restore this version'
  );
}

it('restores a chosen version against the current version after confirmation', async () => {
  mocks.confirm.mockResolvedValue(true);
  mocks.restore.mockResolvedValue(ok({ sha: 'restored' }));
  mocks.invalidate.mockResolvedValue(undefined);
  const root = openVersions();

  const restore = restoreButton(root, 'First version');
  expect(restore).toBeDefined();
  restore?.click();
  await flush();

  expect(mocks.confirm).toHaveBeenCalledOnce();
  expect(mocks.restore).toHaveBeenCalledWith(
    'project-1',
    'earlier',
    'current',
    'Restore an earlier version'
  );
  expect(mocks.invalidate).toHaveBeenCalledWith({
    queryKey: ['code-projects'],
  });
});

it('offers restore for a version made in a draft that is in the history', async () => {
  mocks.confirm.mockResolvedValue(true);
  mocks.restore.mockResolvedValue(ok({ sha: 'restored' }));
  mocks.invalidate.mockResolvedValue(undefined);
  const root = openVersions();

  const restore = restoreButton(root, 'Draft version');
  expect(restore).toBeDefined();
  restore?.click();
  await flush();

  expect(mocks.restore).toHaveBeenCalledWith(
    'project-1',
    'from-draft',
    'current',
    'Restore an earlier version'
  );
});

it('does not offer restore for the current version', () => {
  const root = openVersions();

  expect(restoreButton(root, 'Latest version')).toBeUndefined();
});

it('has no Run tab for a project that does not run on its own', () => {
  const root = openProject();

  expect(tabButton(root, 'Run')).toBeUndefined();
  expect(root.querySelector('[data-testid="run-tab"]')).toBeNull();
  expect(tabButton(root, 'Files')).toBeDefined();
});

it('opens a project that runs on its own on Run, with the run panel', () => {
  const root = openRunnable(
    { worker_id: 'w1', cant_run_reason: null },
    runningApp()
  );

  expect(tabButton(root, 'Run')).toBeDefined();
  expect(root.querySelector('[data-testid="run-tab"]')).not.toBeNull();
  expect(mocks.runStateEnabled).toBe(true);
  expect(root.querySelector('[data-testid="cant-run"]')).toBeNull();
  expect(runButton(root).disabled).toBe(false);
  expect(root.textContent).toContain('Run with input');
  expect(root.textContent).toContain('Runs');
  // Versions are restored on the project's own tab, never from this view.
  expect(root.querySelector('[role="tab"]')).toBeNull();
  expect(root.querySelector('[data-testid="versions-in-project"]')).toBeNull();
});

it('keeps Run waiting for the consent card, as the standalone view does', () => {
  const root = openRunnable(
    { worker_id: 'w1', cant_run_reason: null },
    runningApp({ consented: false, approvedUnattended: false })
  );

  expect(root.querySelector('[data-testid="worker-consent"]')).not.toBeNull();
  expect(root.textContent).toContain('Read rows in Loans');
  expect(runButton(root).disabled).toBe(true);
});

it("says why the newest version can't run and that the last working one runs", () => {
  const root = openRunnable(
    {
      worker_id: 'w1',
      cant_run_reason: 'It asks for a database it was not given.',
    },
    runningApp()
  );

  const notice = root.querySelector('[data-testid="cant-run"]');
  expect(notice?.textContent).toContain(
    "This version can't run yet: It asks for a database it was not given."
  );
  expect(notice?.textContent).toContain(
    'The last working version is the one that runs.'
  );
  expect(runButton(root).disabled).toBe(false);
});

it('shows only the reason when no version has ever been able to run', () => {
  const root = openRunnable({
    worker_id: null,
    cant_run_reason: 'It has no main file.',
  });

  const notice = root.querySelector('[data-testid="cant-run"]');
  expect(notice?.textContent).toBe(
    "This version can't run yet: It has no main file."
  );
  expect(root.querySelector('[data-testid="run-panel"]')).toBeNull();
  expect(root.textContent).not.toContain(
    'This project is not ready to run yet.'
  );
});

it('says a project with nothing to run is not ready yet', () => {
  const root = openRunnable({ worker_id: null, cant_run_reason: null });

  expect(root.textContent).toContain('This project is not ready to run yet.');
  expect(root.querySelector('[data-testid="run-panel"]')).toBeNull();
  expect(root.querySelector('[data-testid="cant-run"]')).toBeNull();
});

it('keeps storage terms and the word worker out of the Run tab', () => {
  for (const worker of [
    runningApp(),
    runningApp({ consented: false, approvedUnattended: false }),
  ]) {
    const root = openRunnable(
      {
        worker_id: 'w1',
        cant_run_reason: 'It asks for a database it was not given.',
      },
      worker
    );
    const text = root.textContent ?? '';
    expect(text).toContain("This version can't run yet");
    expect(text).not.toMatch(BANNED_WORDS);
    expect(text.toLowerCase()).not.toContain('worker');
    dispose?.();
    document.body.innerHTML = '';
  }
});

it('refreshes the running app after a version is restored', async () => {
  mocks.confirm.mockResolvedValue(true);
  mocks.restore.mockResolvedValue(ok({ sha: 'restored' }));
  mocks.invalidate.mockResolvedValue(undefined);
  const root = openRunnable(
    { worker_id: 'w1', cant_run_reason: null },
    runningApp()
  );
  tabButton(root, 'Versions')?.click();

  restoreButton(root, 'First version')?.click();
  await flush();

  expect(mocks.invalidate).toHaveBeenCalledWith({
    queryKey: ['code-projects'],
  });
  expect(mocks.invalidateWorker).toHaveBeenCalledWith('w1');
});
