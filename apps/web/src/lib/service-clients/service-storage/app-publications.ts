/**
 * The `/app-publications` routes of `crates/app_publishing`, mounted by the
 * document storage service: an app's current version opened to visitors
 * outside the workspace. Owner only; the server enforces it. Written by hand
 * until the routes are in the service's OpenAPI document.
 */
import { SERVER_HOSTS } from '@core/constant/servers';
import { fetchWithToken } from '@core/util/fetchWithToken';
import type { ObjectLike } from '@core/util/result';
import { errAsync, okAsync, ResultAsync } from 'neverthrow';
import { z } from 'zod';
import { type CodedError, codedErrorResponse } from './coded-errors';

/**
 * The codes the publication routes answer with, beside a message.
 * `no_domain`: the team has no live domain to serve the app from yet.
 */
export const publicationErrorCodes = [
  'disabled',
  'not_found',
  'forbidden',
  'invalid',
  'no_domain',
  'internal',
] as const;
export type PublicationErrorCode = (typeof publicationErrorCodes)[number];

export type PublicationError = CodedError<PublicationErrorCode>;

const publicationInsert = z.object({
  databaseId: z.string(),
  tableId: z.string(),
  columns: z.array(z.string()),
});

const publicationView = z.object({
  url: z.string(),
  slug: z.string(),
  version: z.number(),
  audience: z.enum(['public', 'invite']),
  queries: z.array(z.string()),
  inserts: z.array(publicationInsert),
  invites: z.array(z.string()),
  publishedAt: z.string(),
  // Absent from a server older than these choices: not the site, not indexed.
  home: z.boolean().default(false),
  indexed: z.boolean().default(false),
});

/** What outside visitors of a published app get, and where. */
export type PublicationView = z.infer<typeof publicationView>;
export type PublicationAudience = PublicationView['audience'];
export type PublicationInsert = z.infer<typeof publicationInsert>;

/** The body of a publish: what visitors may see and add, and who they are. */
export type PublishApp = {
  audience: PublicationAudience;
  queries: string[];
  inserts: PublicationInsert[];
  invites: string[];
  /** Make it the business's site, at the root of its domain. */
  home: boolean;
  /** Let search engines index it. */
  indexed: boolean;
};

const unpublished = z.object({ unpublished: z.boolean() });

const documentStorageHost = SERVER_HOSTS['document-storage-service'];

const publicationErrorResponse = codedErrorResponse(publicationErrorCodes);

function publicationFetch<Schema extends z.ZodType>(
  schema: Schema,
  path: string,
  init: { method: 'GET' | 'PUT' | 'DELETE'; body?: string }
): ResultAsync<z.infer<Schema>, PublicationError[]> {
  return new ResultAsync(
    fetchWithToken<ObjectLike, PublicationErrorCode>(
      `${documentStorageHost}${path}`,
      { ...init, errorResponseHandler: publicationErrorResponse }
    )
  ).andThen((body) => {
    const parsed = schema.safeParse(body);
    if (parsed.success) return okAsync(parsed.data);
    return errAsync<z.infer<Schema>, PublicationError[]>([
      { code: 'INVALID_JSON', message: 'Unexpected publication response' },
    ]);
  });
}

const path = (appId: string) =>
  `/app-publications/${encodeURIComponent(appId)}`;

export const appPublicationsClient = {
  /** The app's publication, or `null` when it is not published. */
  get({ appId }: { appId: string }) {
    return publicationFetch(publicationView.nullable(), path(appId), {
      method: 'GET',
    });
  },
  /** Publish the app's current version, or change what is published. */
  put({ appId, request }: { appId: string; request: PublishApp }) {
    return publicationFetch(publicationView, path(appId), {
      method: 'PUT',
      body: JSON.stringify(request),
    });
  },
  /** Take the app down; its link stops working. */
  delete({ appId }: { appId: string }) {
    return publicationFetch(unpublished, path(appId), { method: 'DELETE' });
  },
};
