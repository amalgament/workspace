import { cleanup, fireEvent, render, screen } from '@solidjs/testing-library';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { PlatformPendingInvites } from './PlatformPendingInvites';

const mocks = vi.hoisted(() => ({
  linkedOrg: vi.fn<() => Promise<string | null>>(),
  leave: vi.fn<(url: string) => void>(),
}));
vi.mock('./platform-step-up', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./platform-step-up')>()),
  leavePage: (url: string) => mocks.leave(url),
}));
vi.mock('@components/app/unsaved-work', () => ({
  hasUnsavedWork: async () => false,
}));
vi.mock('@queries/team/platform-org', () => ({
  fetchTeamPlatformOrg: () => mocks.linkedOrg(),
}));

const ORIGIN = 'https://account.example.com';
const ORG = { id: 'org-1', name: 'Acme Lending', role: 'admin' };
const PENDING = {
  id: 'inv-1',
  email: 'new@example.com',
  role: 'member',
  invitedBy: 'boss@example.com',
  createdAt: '2026-11-10T12:00:00.000Z',
  expiresAt: '2026-11-17T12:00:00.000Z',
  expired: false,
};

const CANNOT_MANAGE =
  "You can't manage invitations for this business from this account.";
const NO_ACCESS = {
  status: 404,
  body: { error: { code: 'not_found', message: 'organization not found' } },
};

type Call = { method: string; url: string };
type Reply = { status: number; body?: unknown };

/** A platform answering by method and path, recording every call. */
function fakePlatform(routes: Record<string, Reply | Reply[]>) {
  const calls: Call[] = [];
  const queues = new Map(
    Object.entries(routes).map(([k, v]) => [k, Array.isArray(v) ? [...v] : v])
  );
  const fetchImpl = vi.fn(
    async (input: RequestInfo | URL, init?: RequestInit) => {
      const method = init?.method ?? 'GET';
      const url = String(input);
      calls.push({ method, url });
      const route = queues.get(`${method} ${url.slice(ORIGIN.length)}`);
      const reply = Array.isArray(route)
        ? route.length > 1
          ? route.shift()
          : route[0]
        : route;
      if (!reply) throw new TypeError('Failed to fetch');
      return new Response(
        reply.body === undefined ? null : JSON.stringify(reply.body),
        { status: reply.status }
      );
    }
  );
  return { calls, fetchImpl: fetchImpl as unknown as typeof fetch };
}

function show(fetchImpl: typeof fetch) {
  render(() => <PlatformPendingInvites origin={ORIGIN} fetch={fetchImpl} />);
}

beforeEach(() => {
  mocks.linkedOrg.mockReset();
  mocks.linkedOrg.mockResolvedValue(ORG.id);
});
afterEach(cleanup);

describe("the team's pending platform invitations", () => {
  it('lists them for an admin of the linked business, with role and sent date', async () => {
    const { calls, fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': {
        status: 200,
        body: {
          items: [
            PENDING,
            {
              ...PENDING,
              id: 'inv-2',
              email: 'old@example.com',
              role: 'admin',
              expired: true,
            },
          ],
        },
      },
    });
    show(fetchImpl);
    expect(await screen.findByText('Pending invitations')).toBeTruthy();
    expect(screen.getByText('new@example.com')).toBeTruthy();
    expect(screen.getByText('old@example.com')).toBeTruthy();
    expect(screen.getByText(/Member · Sent /)).toBeTruthy();
    expect(screen.getByText(/Admin · Sent .* · Expired/)).toBeTruthy();
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      `GET ${ORIGIN}/api/v1/orgs`,
      `GET ${ORIGIN}/api/v1/orgs/org-1/invitations`,
    ]);
  });

  it('resends through the platform and says so', async () => {
    const { calls, fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': {
        status: 200,
        body: { items: [PENDING] },
      },
      'POST /api/v1/orgs/org-1/invitations/inv-1/resend': {
        status: 201,
        body: { id: 'inv-1', delivery: 'sent' },
      },
    });
    show(fetchImpl);
    fireEvent.click(await screen.findByRole('button', { name: 'Resend' }));
    expect(
      await screen.findByText('Invitation sent again to new@example.com.')
    ).toBeTruthy();
    expect(
      calls.some(
        (c) =>
          c.method === 'POST' &&
          c.url === `${ORIGIN}/api/v1/orgs/org-1/invitations/inv-1/resend`
      )
    ).toBe(true);
  });

  it('cancels through the platform and drops the row', async () => {
    const { calls, fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': [
        { status: 200, body: { items: [PENDING] } },
        { status: 200, body: { items: [] } },
      ],
      'DELETE /api/v1/invitations/inv-1': { status: 204 },
    });
    show(fetchImpl);
    fireEvent.click(
      await screen.findByRole('button', { name: 'Cancel invitation' })
    );
    expect(
      await screen.findByText('Invitation to new@example.com cancelled.')
    ).toBeTruthy();
    await vi.waitFor(() =>
      expect(screen.queryByText('new@example.com')).toBeNull()
    );
    expect(
      calls.some(
        (c) =>
          c.method === 'DELETE' &&
          c.url === `${ORIGIN}/api/v1/invitations/inv-1`
      )
    ).toBe(true);
  });

  it("shows the platform's refusal when an action fails", async () => {
    const { fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': {
        status: 200,
        body: { items: [{ ...PENDING, role: 'admin' }] },
      },
      'POST /api/v1/orgs/org-1/invitations/inv-1/resend': {
        status: 403,
        body: {
          error: {
            code: 'forbidden',
            message: 'only an owner can invite an admin',
          },
        },
      },
    });
    show(fetchImpl);
    fireEvent.click(await screen.findByRole('button', { name: 'Resend' }));
    expect(
      await screen.findByText('only an owner can invite an admin')
    ).toBeTruthy();
  });

  it("never lists another business's invitations when the account session is someone else", async () => {
    const { calls, fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': {
        status: 200,
        body: { items: [{ ...ORG, id: 'someone-else', role: 'owner' }] },
      },
      'GET /api/v1/orgs/org-1/invitations/access': NO_ACCESS,
    });
    show(fetchImpl);
    const link = await screen.findByRole('link', { name: 'Switch account' });
    expect(link.getAttribute('href')).toBe(`${ORIGIN}/`);
    // The list's own words: nothing here was being sent.
    expect(screen.getByText(CANNOT_MANAGE)).toBeTruthy();
    expect(screen.queryByText(/Nothing was sent/)).toBeNull();
    expect(calls.map((c) => `${c.method} ${c.url}`)).toEqual([
      `GET ${ORIGIN}/api/v1/orgs`,
      `GET ${ORIGIN}/api/v1/orgs/org-1/invitations/access`,
    ]);
  });

  it('lists, resends and cancels for Amalgament support when the account says this session may', async () => {
    const { calls, fetchImpl } = fakePlatform({
      // The session's own organization is another business.
      'GET /api/v1/orgs': {
        status: 200,
        body: { items: [{ ...ORG, id: 'staff-own', role: 'owner' }] },
      },
      'GET /api/v1/orgs/org-1/invitations/access': {
        status: 200,
        body: {
          org: { id: 'org-1', name: 'Acme Lending' },
          as: 'support',
          roles: ['member', 'admin', 'owner'],
        },
      },
      'GET /api/v1/orgs/org-1/invitations': {
        status: 200,
        body: {
          items: [
            PENDING,
            {
              ...PENDING,
              id: 'inv-2',
              email: 'founder@example.com',
              role: 'owner',
            },
          ],
        },
      },
      'POST /api/v1/orgs/org-1/invitations/inv-1/resend': {
        status: 201,
        body: { id: 'inv-1', delivery: 'sent' },
      },
      'DELETE /api/v1/invitations/inv-2': { status: 204 },
    });
    show(fetchImpl);
    expect(await screen.findByText('new@example.com')).toBeTruthy();
    expect(screen.getByText(/Owner · Sent /)).toBeTruthy();
    expect(screen.queryByText(CANNOT_MANAGE)).toBeNull();
    fireEvent.click(screen.getAllByRole('button', { name: 'Resend' })[0]!);
    expect(
      await screen.findByText('Invitation sent again to new@example.com.')
    ).toBeTruthy();
    fireEvent.click(
      screen.getAllByRole('button', { name: 'Cancel invitation' })[1]!
    );
    expect(
      await screen.findByText('Invitation to founder@example.com cancelled.')
    ).toBeTruthy();
    expect(
      calls.map((c) => `${c.method} ${c.url.slice(ORIGIN.length)}`)
    ).toEqual(
      expect.arrayContaining([
        'POST /api/v1/orgs/org-1/invitations/inv-1/resend',
        'DELETE /api/v1/invitations/inv-2',
      ])
    );
  });

  it('says this account cannot manage them when the account refuses the list, never that nothing was sent', async () => {
    for (const status of [403, 404]) {
      const { fetchImpl } = fakePlatform({
        'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
        'GET /api/v1/orgs/org-1/invitations': {
          status,
          body: {
            error: { code: 'refused', message: 'organization not found' },
          },
        },
      });
      show(fetchImpl);
      expect(await screen.findByText(CANNOT_MANAGE)).toBeTruthy();
      expect(screen.getByRole('link', { name: 'Switch account' })).toBeTruthy();
      expect(screen.queryByText(/Nothing was sent/)).toBeNull();
      expect(screen.queryByText('organization not found')).toBeNull();
      cleanup();
    }
  });

  it('says the list could not be loaded when the account fails for another reason', async () => {
    const { fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': { status: 500 },
    });
    show(fetchImpl);
    expect(
      await screen.findByText('Pending invitations could not be loaded.')
    ).toBeTruthy();
    expect(screen.queryByText(CANNOT_MANAGE)).toBeNull();
    expect(screen.queryByRole('link', { name: 'Switch account' })).toBeNull();
  });

  it('shows nothing when there is nothing pending', async () => {
    const { calls, fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': {
        status: 200,
        body: { items: [] },
      },
    });
    show(fetchImpl);
    await vi.waitFor(() => expect(calls).toHaveLength(2));
    expect(screen.queryByText('Pending invitations')).toBeNull();
  });

  it('offers a fresh sign-in when the account wants a recent one to resend', async () => {
    const { fetchImpl } = fakePlatform({
      'GET /api/v1/orgs': { status: 200, body: { items: [ORG] } },
      'GET /api/v1/orgs/org-1/invitations': {
        status: 200,
        body: { items: [PENDING] },
      },
      'POST /api/v1/orgs/org-1/invitations/inv-1/resend': {
        status: 401,
        body: {
          error: {
            code: 'reauthentication_required',
            message: 'sign in again to continue',
          },
        },
      },
    });
    show(fetchImpl);
    fireEvent.click(await screen.findByRole('button', { name: 'Resend' }));
    fireEvent.click(
      await screen.findByRole('button', { name: 'Sign in again' })
    );
    expect(screen.queryByText('sign in again to continue')).toBeNull();
    await vi.waitFor(() =>
      expect(mocks.leave).toHaveBeenCalledWith(
        'https://account.example.com/auth/step-up?org=org-1'
      )
    );
  });
});
