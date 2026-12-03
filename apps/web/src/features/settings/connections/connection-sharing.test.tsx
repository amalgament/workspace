import type { ConnectionShare, ShareUse } from '@service-cognition/client';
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
import { ConnectionSharing } from './connection-sharing';

const mocks = vi.hoisted(() => ({
  team: null as null | { team: { id: string }; members: { user_id: string }[] },
  shares: [] as ConnectionShare[],
  uses: [] as ShareUse[],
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
  useConnectionSharesQuery: () => ({
    isPending: false,
    isError: false,
    get data() {
      return mocks.shares;
    },
  }),
  useConnectionShareUsesQuery: () => ({
    isPending: false,
    get data() {
      return mocks.uses;
    },
  }),
  useShareConnectionMutation: () => ({ isPending: false, mutate: mocks.share }),
  useRevokeConnectionShareMutation: () => ({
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

describe('ConnectionSharing', () => {
  it('asks once in plain words before team routines may draft in Outlook', () => {
    render(() => <ConnectionSharing appSlug="outlook" />);
    const ask = screen.getByRole('switch', {
      name: 'Let team routines create drafts in your Outlook?',
    });
    expect(
      screen.getByText(/They can’t send\. You can turn this off any time\./)
    ).toBeTruthy();
    fireEvent.click(ask);
    expect(mocks.share).toHaveBeenCalledWith(
      {
        app_slug: 'outlook',
        grantee: { kind: 'team' },
        mode: 'routine_drafts',
      },
      expect.anything()
    );
  });

  it('keeps a routine drafts grant apart from the people grant', () => {
    mocks.shares = [
      {
        id: 'routines',
        app_slug: 'outlook',
        grantee: { kind: 'team' },
        mode: 'routine_drafts',
        created_at: '2026-11-25T12:00:00Z',
      },
    ];
    render(() => <ConnectionSharing appSlug="outlook" />);
    // Allowing routines does not share the mailbox with anyone's AI.
    expect(
      screen.getByRole('switch', { name: 'Share with your team' })
    ).toHaveProperty('checked', false);
    const ask = screen.getByRole('switch', {
      name: 'Let team routines create drafts in your Outlook?',
    });
    expect(ask).toHaveProperty('checked', true);
    fireEvent.click(ask);
    expect(mocks.revoke).toHaveBeenCalledWith(
      { id: 'routines', app_slug: 'outlook' },
      expect.anything()
    );
  });

  it('does not ask about routine drafts for an app without drafts', () => {
    render(() => <ConnectionSharing appSlug="github" />);
    expect(
      screen.queryByRole('switch', { name: /team routines create drafts/ })
    ).toBeNull();
  });

  it('shares with the whole team as view-only when switched on', () => {
    render(() => <ConnectionSharing appSlug="github" />);
    fireEvent.click(
      screen.getByRole('switch', { name: 'Share with your team' })
    );
    expect(mocks.share).toHaveBeenCalledWith(
      { app_slug: 'github', grantee: { kind: 'team' }, mode: 'read_only' },
      expect.anything()
    );
  });

  it('gives one teammate access to make changes, and takes it away', () => {
    render(() => <ConnectionSharing appSlug="github" />);
    // The owner is never offered to themselves.
    expect(
      screen.queryByRole('combobox', { name: 'Access for owner' })
    ).toBeNull();
    const access = screen.getByRole('combobox', { name: 'Access for member' });
    fireEvent.change(access, { target: { value: 'read_write' } });
    expect(mocks.share).toHaveBeenCalledWith(
      {
        app_slug: 'github',
        grantee: { kind: 'member', user_id: MEMBER },
        mode: 'read_write',
      },
      expect.anything()
    );

    mocks.shares = [
      {
        id: 'share-member',
        app_slug: 'github',
        grantee: { kind: 'member', user_id: MEMBER },
        mode: 'read_write',
        created_at: '2026-11-13T12:00:00Z',
      },
    ];
    cleanup();
    render(() => <ConnectionSharing appSlug="github" />);
    fireEvent.change(
      screen.getByRole('combobox', { name: 'Access for member' }),
      { target: { value: 'none' } }
    );
    expect(mocks.revoke).toHaveBeenCalledWith(
      { id: 'share-member', app_slug: 'github' },
      expect.anything()
    );
  });

  it('lists who has access and revokes a grant', () => {
    mocks.shares = [
      {
        id: 'share-team',
        app_slug: 'github',
        grantee: { kind: 'team' },
        mode: 'read_only',
        created_at: '2026-11-13T12:00:00Z',
      },
    ];
    render(() => <ConnectionSharing appSlug="github" />);
    expect(
      screen.getByRole('switch', { name: 'Share with your team' })
    ).toHaveProperty('checked', true);
    const list = screen.getByRole('list');
    expect(within(list).getByText('Everyone on your team')).toBeTruthy();
    fireEvent.click(
      screen.getByRole('button', {
        name: 'Revoke access for Everyone on your team',
      })
    );
    expect(mocks.revoke).toHaveBeenCalledWith(
      { id: 'share-team', app_slug: 'github' },
      expect.anything()
    );
  });

  it('shows who used the connection, without what they sent', () => {
    mocks.uses = [
      {
        owner_id: OWNER,
        app_slug: 'github',
        grantee_id: MEMBER,
        tool: 'GITHUB_CREATE_AN_ISSUE',
        outcome: 'refused',
        used_at: '2026-11-13T12:00:00Z',
      },
    ];
    render(() => <ConnectionSharing appSlug="github" />);
    expect(screen.getByText('GITHUB_CREATE_AN_ISSUE')).toBeTruthy();
    expect(screen.getByText(/Refused/)).toBeTruthy();
  });

  it('asks a person without a team to join one', () => {
    mocks.team = null;
    render(() => <ConnectionSharing appSlug="github" />);
    expect(
      screen.getByText('Join a team to share this connection.')
    ).toBeTruthy();
    expect(screen.queryByRole('switch')).toBeNull();
  });
});
