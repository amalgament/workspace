import { loadResult } from '@core/block';
import {
  catchToResult,
  ThrownResultError,
  throwOnErr,
} from '@core/util/result';
import { z } from 'zod';
import {
  fetchDocumentLocation,
  waitForDocumentSyncServiceReady,
} from '../document-location';
import {
  type DocumentLoadBundle,
  fetchDocumentLoadBundle,
} from './documentLoadBundle';

export type SyncDocumentOpenContext = DocumentLoadBundle & {
  syncService: true;
};

const pendingLocation = z.object({
  type: z.literal('presignedUrl'),
  content: z.object({ state: z.literal('pending') }),
});
const readyLocation = z.object({
  type: z.literal('syncServiceContent'),
  content: z.object({ state: z.literal('ready') }),
});

async function loadBundle(
  documentId: string
): Promise<SyncDocumentOpenContext> {
  const bundle = await throwOnErr(() => fetchDocumentLoadBundle(documentId));
  return { syncService: true, ...bundle };
}

async function loadSyncDocument(
  documentId: string
): Promise<SyncDocumentOpenContext> {
  const [context, initialLocation] = await Promise.all([
    loadBundle(documentId),
    throwOnErr(() => fetchDocumentLocation({ documentId })),
  ]);
  let location: unknown = initialLocation;
  if (pendingLocation.safeParse(location).success) {
    location = await waitForDocumentSyncServiceReady({ documentId });
  }
  // Initialization/repair belongs to the backend. Never fabricate readiness.
  if (!readyLocation.safeParse(location).success) {
    throw new ThrownResultError([
      {
        code: 'INVALID',
        message: 'Document content is not available in sync-service',
      },
    ]);
  }
  return context;
}

/** Open document metadata and authorization once its sync-service content is ready. */
export function fetchSyncDocumentOpenContext(documentId: string) {
  return loadResult(catchToResult(() => loadSyncDocument(documentId)));
}

/**
 * Open document metadata and authorization before selecting its content
 * location. An uploaded file (DOCX) stays in document storage until its first
 * editor seeds it into sync-service, so its location is never sync-service
 * content (stored files or Canvas shared content).
 */
export function fetchFileDocumentOpenContext(documentId: string) {
  return loadResult(catchToResult(() => loadBundle(documentId)));
}
