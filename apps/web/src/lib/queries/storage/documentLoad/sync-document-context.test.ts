import { ok } from 'neverthrow';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  fetchFileDocumentOpenContext,
  fetchSyncDocumentOpenContext,
} from './sync-document-context';

const mocks = vi.hoisted(() => ({
  bundle: vi.fn(),
  location: vi.fn(),
}));
vi.mock('./documentLoadBundle', () => ({
  fetchDocumentLoadBundle: async () => ok(await mocks.bundle()),
}));
vi.mock('../document-location', () => ({
  fetchDocumentLocation: mocks.location,
  waitForDocumentSyncServiceReady: vi.fn(),
}));

const bundle = {
  documentMetadata: {
    documentId: 'doc-1',
    documentName: 'Note',
    documentVersionId: 1,
    owner: 'another-owner',
    fileType: 'md',
  },
  userAccessLevel: 'edit',
  token: 'fresh-test-credential',
};

beforeEach(() => vi.resetAllMocks());

describe('sync document open context', () => {
  it('opens once sync-service content is ready', async () => {
    mocks.bundle.mockResolvedValue(bundle);
    mocks.location.mockResolvedValue(
      ok({ type: 'syncServiceContent', content: { state: 'ready' } })
    );
    expect(
      (await fetchSyncDocumentOpenContext('doc-1'))._unsafeUnwrap()
    ).toEqual({ syncService: true, ...bundle });
  });

  it('fails when the content is not in sync-service', async () => {
    mocks.bundle.mockResolvedValue(bundle);
    mocks.location.mockResolvedValue(
      ok({ type: 'presignedUrl', content: { state: 'ready' } })
    );
    expect((await fetchSyncDocumentOpenContext('doc-1')).isErr()).toBe(true);
  });
});

// An uploaded DOCX lives in document storage until its first editor seeds it
// into sync-service: its location is a presigned URL, never sync content.
describe('stored-file document open context', () => {
  it('opens without requiring sync-service content', async () => {
    mocks.bundle.mockResolvedValue(bundle);
    const opened = (
      await fetchFileDocumentOpenContext('doc-1')
    )._unsafeUnwrap();
    expect(opened).toMatchObject({ token: 'fresh-test-credential' });
    expect(mocks.location).not.toHaveBeenCalled();
  });
});
