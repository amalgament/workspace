import type { SharedMcpServer } from '@service-cognition/client';
import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import type { JSX } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SharedServersWithYouRows } from './shared-with-you';

const mocks = vi.hoisted(() => ({
  servers: [] as SharedMcpServer[],
  hide: vi.fn(),
  failure: vi.fn(),
}));

vi.mock('@core/user', () => ({
  getDisplayName: (id: string | undefined) =>
    id ? id.replace('macro|', '').split('@')[0] : '',
  tryMacroId: (id: string) => id,
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: mocks.failure },
}));
vi.mock('@core/pipedream/ConnectorIcon', () => ({
  PipedreamConnectorIcon: () => null,
}));
vi.mock('@queries/connection-shares/shares', () => ({
  useSharedWithMeQuery: () => ({ isPending: false, data: [] }),
}));
vi.mock('@queries/connection-shares/server-shares', () => ({
  useServersSharedWithMeQuery: () => ({
    isPending: false,
    get data() {
      return mocks.servers;
    },
  }),
  useHideSharedServerMutation: () => ({ isPending: false, mutate: mocks.hide }),
}));
// The row's own layout is the list's business; what it is told is ours.
vi.mock('./integrations-list', () => ({
  IntegrationListRow: (props: {
    name: string;
    description: string;
    statusLabel?: string;
    children?: JSX.Element;
  }) => (
    <div role="row" aria-label={props.name}>
      <span>{props.statusLabel}</span>
      <span>{props.description}</span>
      {props.children}
    </div>
  ),
}));

const KEY = '0123456789abcdef0123456789abcdef';

beforeEach(() => {
  mocks.servers = [
    {
      key: KEY,
      owner_id: 'macro|owner@example.com',
      server_name: 'Notes',
      mode: 'read_only',
      hidden: false,
    },
  ];
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe('SharedServersWithYouRows', () => {
  it('labels a shared server with who shared it and the mode', () => {
    render(() => <SharedServersWithYouRows />);
    const row = screen.getByRole('row', { name: 'Notes' });
    expect(row.textContent).toContain('Shared by owner');
    expect(row.textContent).toContain('Can view');
    // No way to disconnect or change what is someone else's.
    expect(screen.queryByRole('button', { name: /Disconnect/ })).toBeNull();
    expect(screen.queryByRole('button', { name: /Revoke/ })).toBeNull();
  });

  it('shows the mode of a server shared to make changes', () => {
    mocks.servers = [{ ...mocks.servers[0], mode: 'read_write' }];
    render(() => <SharedServersWithYouRows />);
    expect(screen.getByRole('row', { name: 'Notes' }).textContent).toContain(
      'Can make changes'
    );
  });

  it('hides a shared server for the viewer, and shows it again', () => {
    render(() => <SharedServersWithYouRows />);
    fireEvent.click(
      screen.getByRole('button', { name: 'Hide Notes from your tools' })
    );
    expect(mocks.hide).toHaveBeenCalledWith(
      { key: KEY, hidden: true },
      expect.anything()
    );

    mocks.servers = [{ ...mocks.servers[0], hidden: true }];
    cleanup();
    render(() => <SharedServersWithYouRows />);
    expect(screen.getByRole('row', { name: 'Notes' }).textContent).toContain(
      'Hidden'
    );
    fireEvent.click(
      screen.getByRole('button', { name: 'Show Notes in your tools' })
    );
    expect(mocks.hide).toHaveBeenLastCalledWith(
      { key: KEY, hidden: false },
      expect.anything()
    );
  });

  it('lists nothing when nothing is shared', () => {
    mocks.servers = [];
    render(() => <SharedServersWithYouRows />);
    expect(screen.queryByRole('row')).toBeNull();
  });
});
