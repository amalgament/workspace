import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { takeInviteResume } from './platform-step-up';
import { InviteToTeamDialog } from './Team';

const mocks = vi.hoisted(() => ({
  surfaces: { enabled: true },
  account: 'https://account.example.com' as string | undefined,
  workspaceInvite: vi.fn(),
  linkedOrg: vi.fn<() => Promise<string | null>>(),
  leave: vi.fn<(url: string) => void>(),
  unsaved: { value: false },
  confirm: vi.fn(async () => false),
}));
vi.mock('./platform-step-up', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./platform-step-up')>()),
  leavePage: (url: string) => mocks.leave(url),
}));
vi.mock('@components/app/unsaved-work', () => ({
  hasUnsavedWork: async () => mocks.unsaved.value,
}));
vi.mock('@ui', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@ui')>()),
  confirmDialog: () => mocks.confirm(),
}));
// The workspace invite reads the agent teammate flag.
vi.mock('@app/lib/analytics/posthog', () => ({
  useFeatureFlag: () => () => ({ enabled: false, loading: false }),
}));
vi.mock('@queries/team/platform-org', () => ({
  fetchTeamPlatformOrg: () => mocks.linkedOrg(),
}));
vi.mock('@core/constant/featureFlags', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@core/constant/featureFlags')>()),
  amalgamentSurfaces: mocks.surfaces,
  isFeatureEnabled: (flag: { enabled?: boolean }) => flag.enabled === true,
}));
vi.mock('@core/constant/brand', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@core/constant/brand')>()),
  accountOrigin: () => mocks.account,
}));
vi.mock('@queries/team/invites', () => ({
  useInviteToTeamMutation: () => ({
    isPending: false,
    mutate: mocks.workspaceInvite,
  }),
}));
vi.mock('./TeamInviteLinkSection', () => ({
  TeamInviteLinkSection: () => <div>workspace invite link</div>,
}));

type Call = { url: string; init: RequestInit };
type Reply = { status: number; body: unknown };

/** What the platform says to an account it does not let invite here. */
const NO_ACCESS: Reply = {
  status: 404,
  body: { error: { code: 'not_found', message: 'organization not found' } },
};

/**
 * A platform that answers each request with the next reply for its route.
 * `access` is its own answer about this account and the linked business;
 * left out, it refuses.
 */
function fakePlatform(routes: {
  orgs: Reply;
  access?: Reply;
  invite?: Reply[];
}) {
  const calls: Call[] = [];
  const invites = [...(routes.invite ?? [])];
  const fetchImpl = vi.fn(
    async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      calls.push({ url, init: init ?? {} });
      const reply = url.endsWith('/api/v1/orgs')
        ? routes.orgs
        : url.endsWith('/invitations/access')
          ? (routes.access ?? NO_ACCESS)
          : invites.shift();
      if (!reply) throw new TypeError('Failed to fetch');
      return new Response(JSON.stringify(reply.body), {
        status: reply.status,
        headers: { 'content-type': 'application/json' },
      });
    }
  );
  vi.stubGlobal('fetch', fetchImpl);
  return calls;
}

const ORG = { id: 'org-1', name: 'Acme Lending', slug: 'acme', role: 'owner' };

function open() {
  render(() => (
    <InviteToTeamDialog teamId="team-1" canManageLink open onClose={() => {}} />
  ));
}

async function invite(email: string) {
  const field = await screen.findByLabelText('Email address');
  fireEvent.input(field, { target: { value: email } });
  fireEvent.click(screen.getByRole('button', { name: 'Send invitation' }));
}

beforeEach(() => {
  mocks.leave.mockReset();
  mocks.confirm.mockReset();
  mocks.confirm.mockResolvedValue(false);
  mocks.unsaved.value = false;
  sessionStorage.clear();
  mocks.surfaces.enabled = true;
  mocks.account = 'https://account.example.com';
  mocks.workspaceInvite.mockClear();
  mocks.linkedOrg.mockReset();
  mocks.linkedOrg.mockResolvedValue(ORG.id);
});

const MISMATCH =
  'Nothing was sent. Your account is signed in with a different email, or you are not an owner or admin of this business there.';
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('team invite in the Amalgament build', () => {
  it('sends the invitation to the platform with the session cookie and says so', async () => {
    const calls = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
      invite: [
        {
          status: 201,
          body: {
            id: 'i',
            email: 'new@example.com',
            role: 'member',
            delivery: 'sent',
          },
        },
      ],
    });
    open();
    await invite('new@example.com');
    expect(
      await screen.findByText('Invitation sent to new@example.com.')
    ).toBeTruthy();
    expect(calls[0]).toMatchObject({
      url: 'https://account.example.com/api/v1/orgs',
      init: { credentials: 'include' },
    });
    expect(calls[1]?.url).toBe(
      'https://account.example.com/api/v1/orgs/org-1/invitations'
    );
    expect(calls[1]?.init).toMatchObject({
      method: 'POST',
      credentials: 'include',
    });
    expect(JSON.parse(String(calls[1]?.init.body))).toEqual({
      email: 'new@example.com',
      role: 'member',
    });
    expect(mocks.workspaceInvite).not.toHaveBeenCalled();
    expect(screen.queryByText('workspace invite link')).toBeNull();
  });

  it("shows the platform's refusal text", async () => {
    fakePlatform({
      orgs: { status: 200, body: { items: [{ ...ORG, role: 'admin' }] } },
      invite: [
        {
          status: 409,
          body: {
            error: {
              code: 'conflict',
              message: 'that person is already a member',
            },
          },
        },
      ],
    });
    open();
    await invite('dup@example.com');
    expect(
      await screen.findByText('that person is already a member')
    ).toBeTruthy();
  });

  it('offers Admin only to an owner, and sends the chosen role', async () => {
    const calls = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
      invite: [{ status: 201, body: { delivery: 'sent' } }],
    });
    open();
    const role = await screen.findByLabelText('Role');
    fireEvent.change(role, { target: { value: 'admin' } });
    await invite('boss@example.com');
    await screen.findByText('Invitation sent to boss@example.com.');
    expect(JSON.parse(String(calls[1]?.init.body))).toEqual({
      email: 'boss@example.com',
      role: 'admin',
    });
    cleanup();

    fakePlatform({
      orgs: { status: 200, body: { items: [{ ...ORG, role: 'admin' }] } },
    });
    open();
    await screen.findByLabelText('Email address');
    expect(screen.queryByLabelText('Role')).toBeNull();
  });

  it("never invites into the account's only organization when it is not the team's own", async () => {
    // The browser's account session is a different person's: their one
    // organization is some other business.
    const calls = fakePlatform({
      orgs: {
        status: 200,
        body: { items: [{ ...ORG, id: 'someone-else', name: 'New Biz' }] },
      },
      invite: [{ status: 201, body: { delivery: 'sent' } }],
    });
    open();
    expect(await screen.findByText(MISMATCH)).toBeTruthy();
    expect(screen.queryByLabelText('Email address')).toBeNull();
    const link = screen.getByRole('link', { name: 'Switch account' });
    expect(link.getAttribute('href')).toBe('https://account.example.com/');
    // Asked only about the team's own business, and nothing was sent.
    expect(calls.map((c) => `${c.init.method ?? 'GET'} ${c.url}`)).toEqual([
      'GET https://account.example.com/api/v1/orgs',
      'GET https://account.example.com/api/v1/orgs/org-1/invitations/access',
    ]);
  });

  it('does not match by name, and needs an owner or admin there', async () => {
    const named = fakePlatform({
      orgs: {
        status: 200,
        body: {
          items: [
            { ...ORG, id: 'other', name: 'Acme Lending' },
            { ...ORG, id: 'another', name: 'Other' },
          ],
        },
      },
    });
    open();
    expect(await screen.findByText(MISMATCH)).toBeTruthy();
    expect(named.every((c) => (c.init.method ?? 'GET') === 'GET')).toBe(true);
    cleanup();

    const member = fakePlatform({
      orgs: { status: 200, body: { items: [{ ...ORG, role: 'member' }] } },
    });
    open();
    expect(await screen.findByText(MISMATCH)).toBeTruthy();
    expect(screen.queryByLabelText('Email address')).toBeNull();
    expect(member.every((c) => (c.init.method ?? 'GET') === 'GET')).toBe(true);
  });

  describe('Amalgament support, when the account says this session may invite', () => {
    // The session's own organization is some other business; the platform
    // answers for the team's linked one.
    const OWN = { ...ORG, id: 'staff-own', name: 'Amalgament' };
    const access = (roles: string[]) => ({
      status: 200,
      body: {
        org: { id: 'org-1', name: 'Acme Lending' },
        as: 'support',
        roles,
      },
    });

    it('offers Member and Admin and sends the chosen role to the linked business', async () => {
      const calls = fakePlatform({
        orgs: { status: 200, body: { items: [OWN] } },
        access: access(['member', 'admin']),
        invite: [{ status: 201, body: { delivery: 'sent' } }],
      });
      open();
      const role = await screen.findByLabelText('Role');
      expect(
        Array.from(role.querySelectorAll('option')).map((o) => o.textContent)
      ).toEqual(['Member', 'Admin']);
      fireEvent.change(role, { target: { value: 'admin' } });
      await invite('client@example.com');
      await screen.findByText('Invitation sent to client@example.com.');
      const sent = calls.at(-1);
      expect(sent?.url).toBe(
        'https://account.example.com/api/v1/orgs/org-1/invitations'
      );
      expect(sent?.init.credentials).toBe('include');
      expect(JSON.parse(String(sent?.init.body))).toEqual({
        email: 'client@example.com',
        role: 'admin',
      });
      // The account's members page is not support's to open.
      expect(
        screen.queryByRole('link', { name: 'Open members page' })
      ).toBeNull();
    });

    it('offers Owner only when the account says so', async () => {
      const calls = fakePlatform({
        orgs: { status: 200, body: { items: [] } },
        access: access(['member', 'admin', 'owner']),
        invite: [{ status: 201, body: { delivery: 'sent' } }],
      });
      open();
      const role = await screen.findByLabelText('Role');
      expect(
        Array.from(role.querySelectorAll('option')).map((o) => o.textContent)
      ).toEqual(['Member', 'Admin', 'Owner']);
      fireEvent.change(role, { target: { value: 'owner' } });
      await invite('founder@example.com');
      await screen.findByText('Invitation sent to founder@example.com.');
      expect(JSON.parse(String(calls.at(-1)?.init.body))).toEqual({
        email: 'founder@example.com',
        role: 'owner',
      });
    });

    it('trusts only an answer about the linked business that names a role', async () => {
      for (const body of [
        {
          org: { id: 'other', name: 'Other' },
          as: 'support',
          roles: ['member'],
        },
        {
          org: { id: 'org-1', name: 'Acme Lending' },
          as: 'support',
          roles: [],
        },
        {
          org: { id: 'org-1', name: 'Acme Lending' },
          as: 'member',
          roles: ['member'],
        },
        {
          org: { id: 'org-1', name: 'Acme Lending' },
          as: 'support',
          roles: ['superuser'],
        },
      ]) {
        const calls = fakePlatform({
          orgs: { status: 200, body: { items: [OWN] } },
          access: { status: 200, body },
        });
        open();
        expect(await screen.findByText(MISMATCH)).toBeTruthy();
        expect(screen.queryByLabelText('Email address')).toBeNull();
        expect(calls.every((c) => (c.init.method ?? 'GET') === 'GET')).toBe(
          true
        );
        cleanup();
      }
    });

    it("shows the account's refusal when a send is refused", async () => {
      fakePlatform({
        orgs: { status: 200, body: { items: [OWN] } },
        access: access(['member', 'admin', 'owner']),
        invite: [
          {
            status: 409,
            body: {
              error: {
                code: 'conflict',
                message:
                  'this organization already has an owner; its owner invites people',
              },
            },
          },
        ],
      });
      open();
      fireEvent.change(await screen.findByLabelText('Role'), {
        target: { value: 'owner' },
      });
      await invite('late@example.com');
      expect(
        await screen.findByText(
          'this organization already has an owner; its owner invites people'
        )
      ).toBeTruthy();
    });
  });

  it("picks the team's own organization among several", async () => {
    const calls = fakePlatform({
      orgs: {
        status: 200,
        body: { items: [{ ...ORG, id: 'other', name: 'Other' }, ORG] },
      },
      invite: [{ status: 201, body: { delivery: 'sent' } }],
    });
    open();
    await invite('a@example.com');
    await screen.findByText('Invitation sent to a@example.com.');
    expect(calls[1]?.url).toBe(
      'https://account.example.com/api/v1/orgs/org-1/invitations'
    );
  });

  it('sends nothing when the team has no linked business, or the link cannot be read', async () => {
    mocks.linkedOrg.mockResolvedValue(null);
    const unlinked = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
    });
    open();
    expect(
      await screen.findByText(
        'This team is not connected to a business on your account yet, so invitations cannot be sent from here.'
      )
    ).toBeTruthy();
    expect(screen.queryByLabelText('Email address')).toBeNull();
    expect(unlinked).toHaveLength(0);
    cleanup();

    mocks.linkedOrg.mockRejectedValue(new Error('down'));
    const failed = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
    });
    open();
    expect(
      await screen.findByText(
        'Could not reach your account. Sign in to your account and try again.'
      )
    ).toBeTruthy();
    expect(failed).toHaveLength(0);
  });

  it('says the email failed when the platform created the invitation but could not mail it', async () => {
    fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
      invite: [{ status: 201, body: { delivery: 'failed' } }],
    });
    open();
    await invite('x@example.com');
    expect(
      await screen.findByText(
        /Invitation created for x@example.com, but the email could not be sent/
      )
    ).toBeTruthy();
  });

  it('when the platform cannot be reached, says so instead of offering a form', async () => {
    fakePlatform({
      orgs: {
        status: 401,
        body: {
          error: { code: 'unauthenticated', message: 'sign in required' },
        },
      },
    });
    open();
    expect(await screen.findByText('sign in required')).toBeTruthy();
    expect(screen.queryByLabelText('Email address')).toBeNull();
  });
});

describe('team invite elsewhere', () => {
  it('keeps the workspace invite flow when the Amalgament surfaces are off', async () => {
    mocks.surfaces.enabled = false;
    const calls = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
    });
    open();
    expect(await screen.findByText('workspace invite link')).toBeTruthy();
    expect(screen.getByText('Invite to Team')).toBeTruthy();
    expect(calls).toHaveLength(0);
  });

  // The server refuses the workspace's own invite under our sign-in, so with
  // no account site to invite through there is no invite to open.
  it('opens no invite when the surfaces are on and no account origin is configured', async () => {
    mocks.account = undefined;
    const calls = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
    });
    open();
    await Promise.resolve();
    expect(screen.queryByText('workspace invite link')).toBeNull();
    expect(screen.queryByText('Invite to Team')).toBeNull();
    expect(screen.queryByLabelText('Email address')).toBeNull();
    expect(calls).toHaveLength(0);
  });
});

describe('an invitation that needs a recent sign-in', () => {
  const SUPPORT_ACCESS = {
    status: 200,
    body: {
      org: { id: 'org-1', name: 'Acme Lending' },
      as: 'support',
      roles: ['member', 'admin', 'owner'],
    },
  };
  const RECENT_SIGN_IN = {
    status: 401,
    body: {
      error: {
        code: 'reauthentication_required',
        message: 'sign in again to continue',
      },
    },
  };

  function openOn(initial?: { email: string; role: 'owner' | 'admin' | 'member' }) {
    render(() => (
      <InviteToTeamDialog
        teamId="team-1"
        canManageLink
        surface="team-members"
        initial={initial}
        open
        onClose={() => {}}
      />
    ));
  }

  it('offers a fresh sign-in instead of a dead end, and leaves for it keeping the page and the invitation', async () => {
    fakePlatform({
      orgs: { status: 200, body: { items: [] } },
      access: SUPPORT_ACCESS,
      invite: [RECENT_SIGN_IN],
    });
    openOn();
    fireEvent.change(await screen.findByLabelText('Role'), {
      target: { value: 'owner' },
    });
    await invite('founder@example.com');
    const signIn = await screen.findByRole('button', { name: 'Sign in again' });
    expect(screen.queryByText('sign in again to continue')).toBeNull();
    expect(
      screen.getByText(/this needs a recent sign-in/)
    ).toBeTruthy();
    // Nothing happens until the person chooses to sign in again.
    expect(mocks.leave).not.toHaveBeenCalled();
    fireEvent.click(signIn);
    await vi.waitFor(() =>
      expect(mocks.leave).toHaveBeenCalledWith(
        'https://account.example.com/auth/step-up?org=org-1'
      )
    );
    expect(sessionStorage.getItem('redirectUrl')).toBe(window.location.href);
    expect(takeInviteResume('team-members', Date.now())).toEqual({
      email: 'founder@example.com',
      role: 'owner',
    });
  });

  it('asks before leaving when other work is open, and stays when told no', async () => {
    mocks.unsaved.value = true;
    fakePlatform({
      orgs: { status: 200, body: { items: [] } },
      access: SUPPORT_ACCESS,
      invite: [RECENT_SIGN_IN],
    });
    openOn();
    await invite('founder@example.com');
    fireEvent.click(await screen.findByRole('button', { name: 'Sign in again' }));
    await vi.waitFor(() => expect(mocks.confirm).toHaveBeenCalledOnce());
    expect(mocks.leave).not.toHaveBeenCalled();
    expect(takeInviteResume('team-members', Date.now())).toBeNull();
    // Still offered, for when the work is saved.
    await vi.waitFor(() =>
      expect(
        (
          screen.getByRole('button', {
            name: 'Sign in again',
          }) as HTMLButtonElement
        ).disabled
      ).toBe(false)
    );
  });

  it('back from the sign-in, the dialog opens filled in and sends on the first try', async () => {
    const calls = fakePlatform({
      orgs: { status: 200, body: { items: [] } },
      access: SUPPORT_ACCESS,
      invite: [{ status: 201, body: { delivery: 'sent' } }],
    });
    openOn({ email: 'founder@example.com', role: 'owner' });
    const field = (await screen.findByLabelText(
      'Email address'
    )) as HTMLInputElement;
    expect(field.value).toBe('founder@example.com');
    expect((screen.getByLabelText('Role') as HTMLSelectElement).value).toBe('owner');
    fireEvent.click(screen.getByRole('button', { name: 'Send invitation' }));
    await screen.findByText('Invitation sent to founder@example.com.');
    expect(JSON.parse(String(calls.at(-1)?.init.body))).toEqual({
      email: 'founder@example.com',
      role: 'owner',
    });
  });

  it('never sends a kept role the account no longer offers', async () => {
    const calls = fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
      invite: [{ status: 201, body: { delivery: 'sent' } }],
    });
    openOn({ email: 'person@example.com', role: 'owner' });
    await screen.findByLabelText('Email address');
    fireEvent.click(screen.getByRole('button', { name: 'Send invitation' }));
    await screen.findByText('Invitation sent to person@example.com.');
    expect(JSON.parse(String(calls.at(-1)?.init.body)).role).toBe('member');
  });

  it("an ended session is not a step-up: the platform's words are shown as before", async () => {
    fakePlatform({
      orgs: { status: 200, body: { items: [ORG] } },
      invite: [
        {
          status: 401,
          body: { error: { code: 'unauthenticated', message: 'sign in required' } },
        },
      ],
    });
    openOn();
    await invite('person@example.com');
    expect(await screen.findByText('sign in required')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Sign in again' })).toBeNull();
  });
});
