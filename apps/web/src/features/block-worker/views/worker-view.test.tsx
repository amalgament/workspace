import type {
  CreatedWorkerWebhook,
  WorkerDetail,
  WorkerVersionSummary,
  WorkerWebhookStatus,
} from '@service-agent-harness/workers';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { okAsync } from 'neverthrow';
import { afterEach, describe, expect, it, vi } from 'vitest';

const state = vi.hoisted(() => ({
  worker: undefined as WorkerDetail | undefined,
  paused: false,
  versions: [] as WorkerVersionSummary[],
  webhook: null as WorkerWebhookStatus | null,
  enableWorkerWebhook: vi.fn(),
}));

vi.mock('@queries/workers/workers', () => ({
  useWorkerQuery: () => ({
    isPending: false,
    isSuccess: true,
    isError: false,
    data: state.worker,
    refetch: async () => {},
  }),
  useWorkerControlsQuery: () => ({
    isSuccess: true,
    data: { paused: state.paused },
  }),
  useWorkerRunsQuery: () => ({ data: [], isError: false }),
  useWorkerVersionsQuery: () => ({ data: state.versions, isError: false }),
  useWorkerVersionQuery: () => ({ data: undefined, isError: false }),
  useWorkerWebhookQuery: () => ({ isSuccess: true, data: state.webhook }),
  useWorkerSendLimitQuery: () => ({
    isSuccess: true,
    data: { limit: 100, default: 100, ceiling: 500 },
  }),
  setWorkerSendLimit: vi.fn(),
  enableWorkerWebhook: state.enableWorkerWebhook,
  rotateWorkerWebhook: vi.fn(),
  disableWorkerWebhook: vi.fn(),
  allowWorkerVersion: vi.fn(),
  invalidateWorker: vi.fn(),
  restoreWorkerVersion: vi.fn(),
  runWorker: vi.fn(),
}));

// The tab rail measures itself; jsdom has no ResizeObserver.
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
} as unknown as typeof ResizeObserver;

const { WorkerView } = await import('./worker-view');

afterEach(() => {
  cleanup();
  state.versions = [];
});

function worker(overrides: Partial<WorkerDetail>): WorkerDetail {
  return {
    id: 'w1',
    name: 'Lead follow-up',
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
    note: 'Created by AI',
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    ...overrides,
  };
}

function show(
  detail: WorkerDetail,
  paused = false,
  webhook: WorkerWebhookStatus | null = null
) {
  state.worker = detail;
  state.paused = paused;
  state.webhook = webhook;
  render(() => (
    <WorkerView workerId="w1" onAskAi={() => {}} onAskAiFix={() => {}} />
  ));
}

const runButton = () =>
  screen.getByRole('button', { name: 'Run' }) as HTMLButtonElement;

describe('an app that runs on its own', () => {
  it('runs an approved version and never says worker', () => {
    show(worker({}));
    expect(screen.queryByTestId('worker-consent')).toBeNull();
    expect(runButton().disabled).toBe(false);
    expect(
      screen.getByRole('button', { name: 'Ask AI to change' })
    ).toBeTruthy();
    expect(document.body.textContent?.toLowerCase()).not.toContain('worker');
  });

  it('asks a person who has not allowed this version, with its code', () => {
    show(worker({ consented: false, approvedUnattended: false }));
    expect(screen.getByTestId('worker-consent')).toBeTruthy();
    expect(screen.getByText('Read rows in Loans')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Show code' })).toBeTruthy();
    expect(runButton().disabled).toBe(true);
  });

  it('lets the author run a new version and only prompts to approve it', () => {
    show(worker({ consented: true, approvedUnattended: false }));
    expect(screen.queryByTestId('worker-consent')).toBeNull();
    expect(screen.getByTestId('approve-prompt')).toBeTruthy();
    expect(runButton().disabled).toBe(false);
    fireEvent.click(
      screen.getByRole('button', { name: 'Allow to run on its own' })
    );
    expect(screen.getByTestId('worker-consent')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Show code' })).toBeTruthy();
    expect(runButton().disabled).toBe(false);
  });

  it('opens a linked version in Versions', () => {
    state.worker = worker({});
    state.paused = false;
    render(() => (
      <WorkerView
        workerId="w1"
        focusedVersion={1}
        onAskAi={() => {}}
        onAskAiFix={() => {}}
      />
    ));
    expect(
      screen
        .getByRole('tab', { name: 'Versions' })
        .getAttribute('aria-selected')
    ).toBe('true');
  });

  it('says so and keeps Run off when an admin turned it off', () => {
    show(worker({}), true);
    expect(
      screen.getByText(
        "Apps can't run on their own right now. An admin turned this off for your team. Screens still work."
      )
    ).toBeTruthy();
    expect(runButton().disabled).toBe(true);
  });

  it('hides Ask AI from someone who can only run it', () => {
    show(worker({ access: 'view' }));
    expect(
      screen.queryByRole('button', { name: 'Ask AI to change' })
    ).toBeNull();
  });

  it('shows the web address to its managers only, and the address once', async () => {
    show(worker({}));
    expect(screen.queryByTestId('worker-webhook')).toBeNull();
    cleanup();

    const created: CreatedWorkerWebhook = {
      webhook: {
        id: 'h1',
        workerId: 'w1',
        displayId: 'k7pq2mxa',
        createdBy: 'macro|ada@example.com',
        createdAt: '2026-11-14T00:00:00Z',
        rotatedAt: null,
        lastDeliveryAt: null,
        lastDeliveryOutcome: null,
      },
      token: 'mwkh_secret-token',
      path: '/workers/hooks/mwkh_secret-token',
    };
    state.enableWorkerWebhook.mockReturnValue(okAsync(created));
    show(worker({}), false, { enabled: false, webhook: null, recent: [] });
    expect(screen.getByTestId('worker-webhook')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Get an address' }));
    const url = await screen.findByTestId('webhook-url');
    expect(url.textContent).toContain('/workers/hooks/mwkh_secret-token');
    fireEvent.click(screen.getByRole('button', { name: 'Done' }));
    expect(screen.queryByTestId('webhook-url')).toBeNull();
    expect(document.body.textContent).not.toContain('mwkh_secret-token');
  });
});

describe('an app that uses connected apps', () => {
  const connected = {
    reads: [],
    writes: [],
    connections: [{ app: 'gmail', actions: ['GMAIL_SEND_EMAIL'] }],
  };

  it('shows its author what it can do in other apps before they run it', () => {
    show(worker({ manifest: connected, approvedUnattended: false }));
    expect(screen.queryByTestId('worker-consent')).toBeNull();
    expect(screen.getByTestId('worker-connections').textContent).toContain(
      'Send an email from your Gmail (sends or changes something)'
    );
  });

  it('lets only its owner set how many emails it sends a day', () => {
    show(worker({ manifest: connected, access: 'owner' }));
    expect(screen.getByText('Emails and messages per day')).toBeTruthy();
    cleanup();
    show(worker({ manifest: connected, access: 'edit' }));
    expect(screen.queryByText('Emails and messages per day')).toBeNull();
  });

  it('shows the list once, inside the card, while approving it', () => {
    show(worker({ manifest: connected, approvedUnattended: false }));
    fireEvent.click(
      screen.getByRole('button', { name: 'Allow to run on its own' })
    );
    expect(screen.getAllByTestId('worker-connections')).toHaveLength(1);
    expect(
      screen
        .getByTestId('worker-consent')
        .querySelector('[data-testid="worker-connections"]')
    ).toBeTruthy();
  });
});

describe('an app that belongs to a project', () => {
  const versions: WorkerVersionSummary[] = [
    {
      version: 2,
      note: 'Second',
      createdBy: 'macro|ada@example.com',
      createdAt: '2026-11-13T00:00:00Z',
      current: true,
    },
    {
      version: 1,
      note: 'First',
      createdBy: 'macro|ada@example.com',
      createdAt: '2026-11-12T00:00:00Z',
      current: false,
    },
  ];

  function showVersions(detail: WorkerDetail) {
    state.versions = versions;
    show(detail);
    fireEvent.click(screen.getByRole('tab', { name: 'Versions' }));
  }

  it('offers restore for an app with no project', () => {
    showVersions(worker({}));
    expect(
      screen.getByRole('button', { name: 'Restore this version' })
    ).toBeTruthy();
    expect(screen.queryByTestId('versions-in-project')).toBeNull();
  });

  it('sends restore to the project instead of offering it here', () => {
    showVersions(worker({ projectId: 'project-1' }));
    expect(
      screen.queryByRole('button', { name: 'Restore this version' })
    ).toBeNull();
    expect(screen.getByTestId('versions-in-project').textContent).toBe(
      'To restore an earlier version, open its project and use Versions there.'
    );
  });
});

describe('the view inside its project page', () => {
  function embed(detail: WorkerDetail) {
    state.worker = detail;
    state.paused = false;
    render(() => <WorkerView workerId="w1" embedded />);
  }

  it('shows Run and the run history without versions or Ask AI', () => {
    embed(worker({ projectId: 'project-1' }));
    expect(runButton().disabled).toBe(false);
    expect(screen.getByRole('heading', { name: 'Runs' })).toBeTruthy();
    expect(screen.queryByRole('tab')).toBeNull();
    expect(
      screen.queryByRole('button', { name: 'Ask AI to change' })
    ).toBeNull();
  });

  it('keeps Run waiting for the consent card', () => {
    embed(
      worker({
        projectId: 'project-1',
        consented: false,
        approvedUnattended: false,
      })
    );
    expect(screen.getByTestId('worker-consent')).toBeTruthy();
    expect(runButton().disabled).toBe(true);
  });
});
