import { beforeEach, describe, expect, it, vi } from 'vitest';

const drafts = vi.hoisted(() => ({
  signedIn: true,
  list: vi.fn(),
}));

vi.mock('@core/util/reloadForNewerBuild', () => ({
  hasAutomaticReloadHolds: () => false,
  isEditingText: () => false,
}));

vi.mock('@queries/email/local-drafts', () => ({
  documentSignedIn: () => drafts.signedIn,
  flushLocalDrafts: async () => {},
  listLocalDrafts: drafts.list,
}));

import { hasUnsavedWork } from './unsaved-work';

describe('hasUnsavedWork', () => {
  beforeEach(() => {
    drafts.signedIn = true;
    drafts.list.mockReset();
  });

  it('counts a draft not yet synced', async () => {
    drafts.list.mockResolvedValue([{ status: 'pending' }]);
    expect(await hasUnsavedWork()).toBe(true);
  });

  it('counts an unreadable draft store in a signed-in document', async () => {
    drafts.list.mockRejectedValue(new Error('storage failed'));
    expect(await hasUnsavedWork()).toBe(true);
  });

  it('ignores an unreadable draft store in a document that never signed in', async () => {
    // A reload after the session ended: nothing loaded, nothing to save.
    drafts.signedIn = false;
    drafts.list.mockRejectedValue(
      new Error('Sign in to save drafts on this device')
    );
    expect(await hasUnsavedWork()).toBe(false);
  });

  it('still counts real unsynced drafts in a document that never signed in', async () => {
    drafts.signedIn = false;
    drafts.list.mockResolvedValue([{ status: 'pending' }]);
    expect(await hasUnsavedWork()).toBe(true);
  });
});
