import { fireAndForget } from '@core/util/fireAndForget';
import { Telemetry } from '@macro-inc/observability';
import { invalidateUserQuota } from '@queries/auth';
import { staticFileClient } from '@service-static-files/client';
import { contentHash } from './hash';
import { resolveUploadContentType } from './uploadContentType';

/** App-level upload file model; create one with `createUploadFile`. */
export type UploadFile = {
  file: File;
  name: string;
  mimeType: string;
  size: number;
};

export function createUploadFile(file: File): UploadFile {
  return {
    file,
    name: file.name,
    mimeType: file.type,
    size: file.size,
  };
}

/** Remove a failed or unaccepted static upload. */
export async function discardStaticUpload(id: string): Promise<void> {
  const removed = await staticFileClient.deleteFile({ file_id: id });
  if (removed.isErr()) {
    Telemetry.error('Could not remove unused static upload', {
      'file.id': id,
    });
  } else {
    fireAndForget(invalidateUserQuota(), 'file-upload');
  }
}

export async function createStaticUploadFile(
  file: UploadFile,
  signal?: AbortSignal
): Promise<string> {
  const contentType = resolveUploadContentType(file);
  signal?.throwIfAborted();
  // Let reservation finish so cancellation can delete the returned ID.
  const result = await staticFileClient.makePresignedUrl({
    file_name: file.name,
    content_type: contentType,
  });
  fireAndForget(invalidateUserQuota(), 'file-upload');
  if (result.isErr()) throw new Error('Failed to upload file');

  const { upload_url, id } = result.value;
  try {
    signal?.throwIfAborted();
    const uploadResult = await staticFileClient.uploadToPresignedUrl({
      url: upload_url,
      blob: file.file,
      contentType,
      signal,
    });
    if (!uploadResult.success) throw new Error('Failed to upload file');
    signal?.throwIfAborted();
    return id;
  } catch (error) {
    await discardStaticUpload(id);
    throw error;
  }
}

/** Returns a browser-readable source for metadata extraction. */
export function getUploadFilePreviewSource(file: UploadFile): File {
  return file.file;
}

/** Creates the object URL used for local media nodes. */
export function createUploadFilePreviewUrl(file: UploadFile): string {
  return URL.createObjectURL(file.file);
}

/** Builds a stable upload key from the file's name, size and leading bytes. */
export async function getUploadFileCacheKey(
  file: UploadFile,
  chunks = 8
): Promise<string> {
  const hash = await contentHash(
    await file.file.slice(0, chunks * 1024).arrayBuffer()
  );
  return `${file.name}_${file.size}_${hash}`;
}
