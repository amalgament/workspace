import { err, ok, type Result } from 'neverthrow';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useUploadDraftAttachmentsMutation } from './attachment';
import { mountEmailMutation } from './tests/mutation';

const addDraftAttachmentMock = vi.hoisted(() => vi.fn());
const completeDraftAttachmentMock = vi.hoisted(() => vi.fn());
const removeDraftAttachmentMock = vi.hoisted(() => vi.fn());
const uploadToPresignedUrlMock = vi.hoisted(() => vi.fn());
const toastFailureMock = vi.hoisted(() => vi.fn());
const fetchMock = vi.hoisted(() => vi.fn());
const contentHashMock = vi.hoisted(() => vi.fn(async () => 'a'.repeat(64)));

vi.mock('@service-email/client', () => ({
  emailClient: {
    addDraftAttachment: addDraftAttachmentMock,
    completeDraftAttachment: completeDraftAttachmentMock,
    removeDraftAttachment: removeDraftAttachmentMock,
  },
}));

vi.mock('@service-storage/util/uploadToPresignedUrl', () => ({
  uploadToPresignedUrl: uploadToPresignedUrlMock,
}));

vi.mock('@core/util/hash', () => ({
  contentHash: contentHashMock,
}));

vi.mock('@core/component/Toast/Toast', () => ({
  toast: { failure: toastFailureMock },
}));

// jsdom's File lacks arrayBuffer()
const file = () => {
  const f = new File([new Uint8Array([1, 2, 3])], 'demo.pdf', {
    type: 'application/pdf',
  });
  Object.defineProperty(f, 'arrayBuffer', {
    value: async () => new Uint8Array([1, 2, 3]).buffer,
  });
  return f;
};

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubGlobal('fetch', fetchMock);
  fetchMock.mockReset();
  addDraftAttachmentMock.mockResolvedValue(
    ok({
      attachment_id: 'att-1',
      upload_url: 'https://bucket/att-1',
      content_type: 'application/pdf',
    })
  );
  removeDraftAttachmentMock.mockResolvedValue(ok(undefined));
  completeDraftAttachmentMock.mockResolvedValue(ok(undefined));
});
afterEach(() => vi.unstubAllGlobals());

describe('useUploadDraftAttachmentsMutation', () => {
  it('assigns the attachment id before the content upload completes', async () => {
    const upload = Promise.withResolvers<Result<void, never>>();
    uploadToPresignedUrlMock.mockReturnValue(upload.promise);
    const onAttachmentAdded = vi.fn();
    const attachment = file();

    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    const pending = mutation.mutateAsync({
      draftID: 'draft-1',
      attachments: [attachment],
      onAttachmentAdded,
    });

    await vi.waitFor(() => expect(onAttachmentAdded).toHaveBeenCalled());
    expect(onAttachmentAdded).toHaveBeenCalledWith(attachment, 'att-1');

    upload.resolve(ok(undefined));
    await pending;
    expect(toastFailureMock).not.toHaveBeenCalled();
  });

  it('cleans up a created record when its durable receipt cannot be written', async () => {
    const attachment = file();
    const clear = vi.fn();
    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    await expect(
      mutation.mutateAsync({
        draftID: 'draft-1',
        attachments: [attachment],
        onAttachmentAdded: async () => {
          throw new Error('Disk full');
        },
        onAttachmentUploadFailed: clear,
      })
    ).rejects.toThrow('Upload failed');
    expect(uploadToPresignedUrlMock).not.toHaveBeenCalled();
    expect(removeDraftAttachmentMock).toHaveBeenCalledWith(
      { draftID: 'draft-1', attachmentID: 'att-1' },
      undefined
    );
    expect(clear).toHaveBeenCalledWith(attachment);
  });

  it('retains a successful upload when recording its receipt fails', async () => {
    uploadToPresignedUrlMock.mockResolvedValue(ok(undefined));
    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    await expect(
      mutation.mutateAsync({
        draftID: 'draft-1',
        attachments: [file()],
        onAttachmentUploaded: async () => {
          throw new Error('Disk full');
        },
      })
    ).rejects.toThrow('Disk full');
    expect(uploadToPresignedUrlMock).toHaveBeenCalledOnce();
    expect(removeDraftAttachmentMock).not.toHaveBeenCalled();
  });

  it('keeps the id when the record removal fails after a failed upload', async () => {
    uploadToPresignedUrlMock.mockResolvedValue(
      err([{ code: 'SERVER_ERROR', message: 'upload failed' }])
    );
    removeDraftAttachmentMock.mockResolvedValue(
      err([{ code: 'SERVER_ERROR', message: 'removal failed' }])
    );
    const onAttachmentUploadFailed = vi.fn();
    const attachment = file();

    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    await expect(
      mutation.mutateAsync({
        draftID: 'draft-1',
        attachments: [attachment],
        onAttachmentUploadFailed,
      })
    ).rejects.toThrow('upload failed');

    expect(removeDraftAttachmentMock).toHaveBeenCalled();
    expect(onAttachmentUploadFailed).not.toHaveBeenCalled();
    expect(toastFailureMock).toHaveBeenCalledWith('Failed to save attachments');
  });

  it('removes the record and clears the id when the content upload throws', async () => {
    uploadToPresignedUrlMock.mockRejectedValue(new Error('network dropped'));
    const onAttachmentUploadFailed = vi.fn();
    const attachment = file();

    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    await expect(
      mutation.mutateAsync({
        draftID: 'draft-1',
        attachments: [attachment],
        onAttachmentUploadFailed,
      })
    ).rejects.toThrow('Upload failed');

    expect(removeDraftAttachmentMock).toHaveBeenCalledWith(
      { draftID: 'draft-1', attachmentID: 'att-1' },
      undefined
    );
    expect(onAttachmentUploadFailed).toHaveBeenCalledWith(attachment);
    expect(toastFailureMock).toHaveBeenCalledWith('Failed to save attachments');
  });

  it('removes the record and clears the id when the content upload fails', async () => {
    uploadToPresignedUrlMock.mockResolvedValue(
      err([{ code: 'SERVER_ERROR', message: 'upload failed' }])
    );
    const onAttachmentAdded = vi.fn();
    const onAttachmentUploadFailed = vi.fn();
    const attachment = file();

    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    await expect(
      mutation.mutateAsync({
        draftID: 'draft-1',
        attachments: [attachment],
        onAttachmentAdded,
        onAttachmentUploadFailed,
      })
    ).rejects.toThrow('upload failed');

    expect(onAttachmentAdded).toHaveBeenCalledWith(attachment, 'att-1');
    expect(removeDraftAttachmentMock).toHaveBeenCalledWith(
      { draftID: 'draft-1', attachmentID: 'att-1' },
      undefined
    );
    expect(onAttachmentUploadFailed).toHaveBeenCalledWith(attachment);
    expect(toastFailureMock).toHaveBeenCalledWith('Failed to save attachments');
  });

  it('fails with readable copy when S3 rejects the content upload', async () => {
    const storage = await vi.importActual<
      typeof import('@service-storage/util/uploadToPresignedUrl')
    >('@service-storage/util/uploadToPresignedUrl');
    uploadToPresignedUrlMock.mockImplementation(storage.uploadToPresignedUrl);
    fetchMock.mockResolvedValue(
      new Response(
        '<?xml version="1.0" encoding="UTF-8"?>\n<Error><Code>AccessDenied</Code><Message>no VPC endpoint policy allows the s3:PutObject action</Message><RequestId>9T8VG69R5KVNCQFK</RequestId></Error>',
        { status: 403 }
      )
    );
    const onAttachmentUploadFailed = vi.fn();
    const attachment = file();

    const mutation = mountEmailMutation(useUploadDraftAttachmentsMutation);
    await expect(
      mutation.mutateAsync({
        draftID: 'draft-1',
        attachments: [attachment],
        onAttachmentUploadFailed,
      })
    ).rejects.toThrow(/^Upload failed$/);
    expect(fetchMock).toHaveBeenCalledWith(
      'https://bucket/att-1',
      expect.objectContaining({ method: 'PUT' })
    );
    expect(onAttachmentUploadFailed).toHaveBeenCalledWith(attachment);
  });
});
