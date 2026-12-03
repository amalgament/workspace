import { describe, expect, it, vi } from 'vitest';
import { fetchBusinesses } from './businesses';

const ORIGIN = 'https://account.example.com';

type Reply = { status: number; body?: unknown } | 'network';

function platform(replies: { orgs: Reply; staff: Reply; agency?: Reply }) {
  const calls: { url: string; init: RequestInit }[] = [];
  const fetchImpl = vi.fn(
    async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      calls.push({ url, init: init ?? {} });
      const reply = url.endsWith('/api/v1/staff/orgs')
        ? replies.staff
        : url.endsWith('/api/v1/agency/orgs')
          ? (replies.agency ?? { status: 200, body: { items: [] } })
          : replies.orgs;
      if (reply === 'network') throw new TypeError('Failed to fetch');
      return new Response(JSON.stringify(reply.body ?? {}), {
        status: reply.status,
        headers: { 'content-type': 'application/json' },
      });
    }
  ) as unknown as typeof fetch;
  return { calls, fetchImpl };
}

const OWN = { id: 'org-own', name: 'Acme', slug: 'acme', role: 'owner' };
const CLIENT = { id: 'org-client', name: 'Birch', slug: 'birch' };

describe('fetchBusinesses', () => {
  it('reads every list with the platform cookie and merges them', async () => {
    const { calls, fetchImpl } = platform({
      orgs: { status: 200, body: { items: [OWN] } },
      staff: { status: 200, body: { items: [CLIENT] } },
    });
    expect(await fetchBusinesses(ORIGIN, fetchImpl)).toEqual([
      { id: 'org-own', name: 'Acme', support: false },
      { id: 'org-client', name: 'Birch', support: true },
    ]);
    expect(calls.map((c) => c.url).sort()).toEqual([
      `${ORIGIN}/api/v1/agency/orgs`,
      `${ORIGIN}/api/v1/orgs`,
      `${ORIGIN}/api/v1/staff/orgs`,
    ]);
    for (const call of calls) {
      expect(call.init.credentials).toBe('include');
      expect(call.init.method).toBe('GET');
    }
  });

  it('adds client businesses managed as an agency, marked agency', async () => {
    const { fetchImpl } = platform({
      orgs: { status: 200, body: { items: [OWN] } },
      staff: { status: 404, body: { error: { message: 'not found' } } },
      agency: {
        status: 200,
        body: { items: [{ id: 'org-agency-client', name: 'Cedar', slug: 'cedar' }] },
      },
    });
    expect(await fetchBusinesses(ORIGIN, fetchImpl)).toEqual([
      { id: 'org-own', name: 'Acme', support: false },
      { id: 'org-agency-client', name: 'Cedar', support: false, agency: true },
    ]);
  });

  it('never reads the agency list for a support seat', async () => {
    const { calls, fetchImpl } = platform({
      orgs: { status: 200, body: { items: [OWN] } },
      staff: { status: 200, body: { items: [CLIENT] } },
      agency: {
        status: 200,
        body: { items: [{ id: 'org-agency-client', name: 'Cedar', slug: 'cedar' }] },
      },
    });
    expect(await fetchBusinesses(ORIGIN, fetchImpl, true)).toEqual([
      { id: 'org-own', name: 'Acme', support: false },
      { id: 'org-client', name: 'Birch', support: true },
    ]);
    expect(calls.map((c) => c.url)).not.toContain(`${ORIGIN}/api/v1/agency/orgs`);
  });

  it('treats a failed agency read as no client businesses', async () => {
    const { fetchImpl } = platform({
      orgs: { status: 200, body: { items: [OWN] } },
      staff: { status: 404 },
      agency: 'network',
    });
    expect(await fetchBusinesses(ORIGIN, fetchImpl)).toEqual([
      { id: 'org-own', name: 'Acme', support: false },
    ]);
  });

  it('treats the staff 404 (not staff) as no supported businesses', async () => {
    const { fetchImpl } = platform({
      orgs: { status: 200, body: { items: [OWN] } },
      staff: { status: 404, body: { error: { message: 'not found' } } },
    });
    expect(await fetchBusinesses(ORIGIN, fetchImpl)).toEqual([
      { id: 'org-own', name: 'Acme', support: false },
    ]);
  });

  it('shows no switcher when the own list cannot be read', async () => {
    for (const orgs of [{ status: 401 }, 'network'] as const) {
      const { fetchImpl } = platform({
        orgs,
        staff: { status: 200, body: { items: [CLIENT] } },
      });
      expect(await fetchBusinesses(ORIGIN, fetchImpl)).toEqual([]);
    }
  });

  it('drops malformed entries', async () => {
    const { fetchImpl } = platform({
      orgs: { status: 200, body: { items: [OWN, { id: 3 }, null] } },
      staff: { status: 200, body: { items: 'nope' } },
    });
    expect(await fetchBusinesses(ORIGIN, fetchImpl)).toEqual([
      { id: 'org-own', name: 'Acme', support: false },
    ]);
  });
});
