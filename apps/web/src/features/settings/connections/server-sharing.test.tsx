import type {
  McpServerShare,
  McpServerShareUse,
} from '@service-cognition/client';
import {
  cleanup,
  fireEvent,
  render,
  screen,
  within,
} from '@solidjs/testing-library';
import type { ComponentProps } from 'solid-js';
import { For } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ServerSharing } from './server-sharing';

const mocks = vi.hoisted(() => ({
  team: null as null | { team: { id: string }; members: { user_id: string }[] },
  shares: [] as McpServerShare[],
  uses: [] as McpServerShareUse[],
  share: vi.fn(),
  revoke: vi.fn(),
  failure: vi.fn(),
}));

vi.mock('@core/context/user', () => ({
  useUserId: () => () => 'macro|owner@example.com',
}));
vi.mock('@core/user', () => ({
  getDisplayName: (id: string | undefined) =>
    id ? id.replace('macro|', '').split('@')[0] : '',
  tryMacroId: (id: string) => id,
}));
vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: mocks.failure },
}));
vi.mock('@queries/team/teams', () => ({
  useCurrentTeamQuery: () => ({
    isPending: false,
    get data() {
      return mocks.team;
    },
  }),
}));
vi.mock('@queries/connection-shares/shares', () => ({
  useConnectionSharesQuery: () => ({ isPending: false, data: [] }),
  useConnectionShareUsesQuery: () => ({ isPending: false, data: [] }),
  useShareConnectionMutation: () => ({ isPending: false, mutate: vi.fn() }),
  useRevokeConnectionShareMutation: () => ({
    isPending: false,
    mutate: vi.fn(),
  }),
}));
vi.mock('@queries/connection-shares/server-shares', () => ({
  useServerSharesQuery: () => ({
    isPending: false,
    isError: false,
    get data() {
      return mocks.shares;
    },
  }),
  useServerShareUsesQuery: () => ({
    isPending: false,
    get data() {
      return mocks.uses;
    },
  }),
  useShareServerMutation: () => ({ isPending: false, mutate: mocks.share }),
  useRevokeServerShareMutation: () => ({
    isPending: false,
    mutate: mocks.revoke,
  }),
}));
// A native select stands in for the Kobalte menu: the same label, options
// and change contract.
vi.mock('../components/settings-select', () => ({
  SettingsSelect: (
    props: ComponentProps<
      typeof import('../components/settings-select').SettingsSelect
    >
  ) => (
    <select
      aria-label={props.label}
      value={props.value ?? ''}
      disabled={props.disabled}
      onChange={(event) => props.onChange(event.currentTarget.value)}
    >
      <For each={props.options}>
        {(option) => <option value={option.id}>{option.name}</option>}
      </For>
    </select>
  ),
}));

const OWNER = 'macro|owner@example.com';
const MEMBER = 'macro|member@example.com';
const URL = 'https://notes.example.com/mcp';

beforeEach(() => {
  mocks.team = {
    team: { id: 'team' },
    members: [{ user_id: OWNER }, { user_id: MEMBER }],
  };
  mocks.shares = [];
  mocks.uses = [];
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe('ServerSharing', () => {
  it('says plainly what view only relies on, and when a shared server runs', () => {
    render(() => <ServerSharing url={URL} />);
    expect(
      screen.getByText(
        /View only relies on what this server says about each tool\./
      )
    ).toBeTruthy();
    expect(
      screen.getByText(/works only while your teammate is present/)
    ).toBeTruthy();
  });

  it('shares with the whole team as view only when switched on', () => {
    render(() => <ServerSharing url={URL} />);
    fireEvent.click(
      screen.getByRole('switch', { name: 'Share with your team' })
    );
    expect(mocks.share).toHaveBeenCalledWith(
      { url: URL, grantee: { kind: 'team' }, mode: 'read_only' },
      expect.anything()
    );
  });

  it('gives one teammate access to make changes, and takes it away', () => {
    render(() => <ServerSharing url={URL} />);
    // The owner is never offered to themselves.
    expect(
      screen.queryByRole('combobox', { name: 'Access for owner' })
    ).toBeNull();
    fireEvent.change(
      screen.getByRole('combobox', { name: 'Access for member' }),
      { target: { value: 'read_write' } }
    );
    expect(mocks.share).toHaveBeenCalledWith(
      {
        url: URL,
        grantee: { kind: 'member', user_id: MEMBER },
        mode: 'read_write',
      },
      expect.anything()
    );

    mocks.shares = [
      {
        id: 'share-member',
        url: URL,
        grantee: { kind: 'member', user_id: MEMBER },
        mode: 'read_write',
        created_at: '2026-11-17T12:00:00Z',
      },
    ];
    cleanup();
    render(() => <ServerSharing url={URL} />);
    fireEvent.change(
      screen.getByRole('combobox', { name: 'Access for member' }),
      { target: { value: 'none' } }
    );
    expect(mocks.revoke).toHaveBeenCalledWith(
      { id: 'share-member', url: URL },
      expect.anything()
    );
  });

  it('lists the current shares and removes one', () => {
    mocks.shares = [
      {
        id: 'share-team',
        url: URL,
        grantee: { kind: 'team' },
        mode: 'read_only',
        created_at: '2026-11-17T12:00:00Z',
      },
    ];
    render(() => <ServerSharing url={URL} />);
    const list = screen.getByRole('list');
    expect(within(list).getByText('Everyone on your team')).toBeTruthy();
    expect(within(list).getByText(/Can view/)).toBeTruthy();
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Revoke access for Everyone on your team',
      })
    );
    expect(mocks.revoke).toHaveBeenCalledWith(
      { id: 'share-team', url: URL },
      expect.anything()
    );
  });

  it('shows who used the server and which tool, without what they sent', () => {
    mocks.uses = [
      {
        key: '0123456789abcdef0123456789abcdef',
        owner_id: OWNER,
        grantee_id: MEMBER,
        tool: 'write_note',
        outcome: 'refused',
        used_at: '2026-11-17T12:00:00Z',
      },
    ];
    render(() => <ServerSharing url={URL} />);
    expect(screen.getByText('write_note')).toBeTruthy();
    expect(screen.getByText(/Refused/)).toBeTruthy();
  });

  it('asks a person without a team to join one', () => {
    mocks.team = null;
    render(() => <ServerSharing url={URL} />);
    expect(screen.getByText('Join a team to share this server.')).toBeTruthy();
    expect(screen.queryByRole('switch')).toBeNull();
  });
});
