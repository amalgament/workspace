import { ThrownResultError } from '@core/util/result';
import { err, ok } from 'neverthrow';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { downloadExportedDocument } from './downloadExportedDocument';

const mocks = vi.hoisted(() => ({
  exportDocument: vi.fn(),
  fetch: vi.fn(),
}));
vi.mock('../client', () => ({
  storageServiceClient: { exportDocument: mocks.exportDocument },
}));

const docx = new Uint8Array([80, 75, 3, 4, 20, 0]);

describe('downloadExportedDocument', () => {
  beforeEach(() => {
    mocks.exportDocument.mockReset();
    mocks.fetch.mockReset();
    vi.stubGlobal('fetch', mocks.fetch);
  });
  afterEach(() => vi.unstubAllGlobals());

  it('downloads the exported file bytes from the presigned URL', async () => {
    mocks.exportDocument.mockResolvedValue(
      ok({ presigned_url: 'https://bucket/export.docx' })
    );
    mocks.fetch.mockResolvedValue(new Response(docx));
    const bytes = await downloadExportedDocument({ documentId: 'doc' });
    expect(bytes).toBeInstanceOf(Uint8Array);
    expect(bytes).toEqual(docx);
    expect(mocks.exportDocument).toHaveBeenCalledWith({ documentId: 'doc' });
    expect(mocks.fetch).toHaveBeenCalledWith(
      'https://bucket/export.docx',
      undefined
    );
  });

  it('fails when the export or the download fails', async () => {
    mocks.exportDocument.mockResolvedValueOnce(
      err([{ code: 'SERVER_ERROR', message: 'boom' }])
    );
    await expect(
      downloadExportedDocument({ documentId: 'doc' })
    ).rejects.toMatchObject({
      errors: [{ code: 'SERVER_ERROR', message: 'boom' }],
    });
    mocks.exportDocument.mockResolvedValueOnce(
      ok({ presigned_url: 'https://bucket/export.docx' })
    );
    mocks.fetch.mockResolvedValueOnce(new Response('', { status: 403 }));
    await expect(
      downloadExportedDocument({ documentId: 'doc' })
    ).rejects.toThrow('Unable to download the exported document');
  });

  it('identifies a processing response without downloading or caching an empty file', async () => {
    mocks.exportDocument.mockResolvedValue(
      err([{ code: 'CONFLICT', message: 'Resource conflict' }])
    );
    await expect(
      downloadExportedDocument({ documentId: 'doc' })
    ).rejects.toEqual(
      new ThrownResultError([
        { code: 'CONFLICT', message: 'Resource conflict' },
      ])
    );
    expect(mocks.fetch).not.toHaveBeenCalled();
  });
});
