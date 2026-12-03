import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  clearInviteResume,
  RESUME_WINDOW_MS,
  type StepUpEffects,
  saveInviteResume,
  stepUpForPlatformAction,
  takeInviteResume,
} from './platform-step-up';

const ACCOUNT = 'https://account.example.com';
const NOW = 1_800_000_000_000;
const DRAFT = { email: 'founder@example.com', role: 'owner' as const };

beforeEach(() => {
  sessionStorage.clear();
});

describe('the invitation kept across a fresh sign-in', () => {
  it('reopens once, on the surface it was written on', () => {
    saveInviteResume('team-members', DRAFT, NOW);
    expect(takeInviteResume('team-sidebar', NOW + 1000)).toBeNull();
    expect(takeInviteResume('team-members', NOW + 1000)).toEqual(DRAFT);
    expect(takeInviteResume('team-members', NOW + 2000)).toBeNull();
  });

  it('is dropped once a sign-in would no longer count as recent', () => {
    saveInviteResume('team-members', DRAFT, NOW);
    expect(takeInviteResume('team-members', NOW + RESUME_WINDOW_MS)).toBeNull();
    expect(sessionStorage.length).toBe(0);
    // A clock that went backwards is not trusted either.
    saveInviteResume('team-members', DRAFT, NOW);
    expect(takeInviteResume('team-members', NOW - 1)).toBeNull();
  });

  it('ignores anything stored in another shape', () => {
    for (const raw of [
      'not json',
      JSON.stringify({ surface: 'team-members', email: 'a@b.c', role: 'god', at: NOW }),
      JSON.stringify({ surface: 'elsewhere', email: 'a@b.c', role: 'member', at: NOW }),
      JSON.stringify({ surface: 'team-members', role: 'member', at: NOW }),
    ]) {
      sessionStorage.setItem('amalgament:platform-invite-resume', raw);
      expect(takeInviteResume('team-members', NOW), raw).toBeNull();
      expect(sessionStorage.length, raw).toBe(0);
    }
  });

  it('sign-out forgets it', () => {
    saveInviteResume('team-members', DRAFT, NOW);
    clearInviteResume();
    expect(takeInviteResume('team-members', NOW)).toBeNull();
  });
});

function effects(overrides: Partial<StepUpEffects> = {}) {
  const kept: string[] = [];
  const left: string[] = [];
  const all: StepUpEffects = {
    hasUnsavedWork: async () => false,
    confirmLeave: vi.fn(async () => true),
    keepReturnPage: (href) => kept.push(href),
    leave: (url) => left.push(url),
    href: 'https://app.example.com/app/settings/team',
    now: NOW,
    ...overrides,
  };
  return { all, kept, left };
}

describe('leaving for a fresh sign-in', () => {
  it('keeps this page and the invitation, then goes to the account site step-up for the organization', async () => {
    const e = effects();
    const outcome = await stepUpForPlatformAction(
      {
        accountOrigin: `${ACCOUNT}/`,
        orgId: 'org 1',
        resume: { surface: 'team-members', draft: DRAFT },
      },
      e.all
    );
    expect(outcome).toBe('left');
    expect(e.left).toEqual([`${ACCOUNT}/auth/step-up?org=org%201`]);
    expect(e.kept).toEqual(['https://app.example.com/app/settings/team']);
    expect(e.all.confirmLeave).not.toHaveBeenCalled();
    expect(takeInviteResume('team-members', NOW)).toEqual(DRAFT);
  });

  it('asks first when other work on the page would be lost, and stays when the person says no', async () => {
    const e = effects({
      hasUnsavedWork: async () => true,
      confirmLeave: vi.fn(async () => false),
    });
    const outcome = await stepUpForPlatformAction(
      {
        accountOrigin: ACCOUNT,
        orgId: 'org-1',
        resume: { surface: 'team-members', draft: DRAFT },
      },
      e.all
    );
    expect(outcome).toBe('stayed');
    expect(e.all.confirmLeave).toHaveBeenCalledOnce();
    expect(e.left).toEqual([]);
    expect(e.kept).toEqual([]);
    expect(takeInviteResume('team-members', NOW)).toBeNull();
  });

  it('leaves when the person confirms', async () => {
    const e = effects({ hasUnsavedWork: async () => true });
    expect(
      await stepUpForPlatformAction(
        { accountOrigin: ACCOUNT, orgId: 'org-1' },
        e.all
      )
    ).toBe('left');
    expect(e.left).toEqual([`${ACCOUNT}/auth/step-up?org=org-1`]);
  });
});
